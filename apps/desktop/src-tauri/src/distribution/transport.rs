//! One HTTPS pool per employee session. Tokens, nonces and device proofs are
//! request-local. The separate OSS client never receives Console credentials.
use super::{config, hex, valid, BASE, CONFIG, INVALID};
use crate::diagnostics;
use reqwest::{Client, Method, Response};
use ring::signature::{Ed25519KeyPair, KeyPair};
use sha2::{Digest, Sha256};
use std::time::Duration;

const CHALLENGE: &str = "enterprise-challenge";
const DELIVERY: &str = "enterprise-distribution";
const RETRIES: u32 = 3;
const TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn temporary(message: &str) -> bool {
    message.starts_with("[DELIVERY_NETWORK] ") || message.starts_with("[DELIVERY_SERVICE] ")
}

pub(super) struct Transport {
    client: Client,
    origin: String,
    timeout: Duration,
    backoff: Duration,
}

struct Failure {
    message: &'static str,
    retry: bool,
}

impl Failure {
    fn stop(message: &'static str) -> Self {
        Self {
            message,
            retry: false,
        }
    }

    fn network(source: &'static str, error: reqwest::Error) -> Self {
        let code = diagnostics::http_error(source, &error);
        let message = match code {
            "ETIMEDOUT" => "[DELIVERY_NETWORK] 工作台发行服务连接超时，请检查网络后重试",
            "TLS_CERTIFICATE" => {
                return Self::stop(
                    "[DELIVERY_NETWORK] 工作台发行服务证书验证失败，请检查系统时间和网络",
                )
            }
            "TLS" => {
                return Self::stop("[DELIVERY_NETWORK] 工作台发行服务 TLS 连接失败，请检查网络")
            }
            "DNS" => "[DELIVERY_NETWORK] 工作台发行服务域名解析失败，请检查网络后重试",
            "ENETUNREACH" => "[DELIVERY_NETWORK] 工作台发行服务网络不可达，请检查网络后重试",
            "PROXY" => "[DELIVERY_NETWORK] 无法通过代理连接工作台发行服务，请检查网络后重试",
            "ECONNRESET" => "[DELIVERY_NETWORK] 工作台发行服务连接重置，请检查网络后重试",
            "ECONNREFUSED" => "[DELIVERY_NETWORK] 工作台发行服务拒绝连接，请稍后重试",
            _ => "[DELIVERY_NETWORK] 工作台发行服务连接中断，请检查网络后重试",
        };
        Self {
            message,
            retry: !error.is_builder() && !error.is_redirect(),
        }
    }

    fn accept(source: &'static str, response: Response) -> Result<Response, Self> {
        diagnostics::http_response(source, &response);
        let status = response.status().as_u16();
        let message = match status {
            200 => return Ok(response),
            401 => "[DELIVERY_AUTH] 当前企业登录无法通过发行授权核验",
            403 => "[DELIVERY_AUTH] 账号、序列号或设备未获授权。已有工作台可继续使用",
            404 => NOT_FOUND,
            409 => "设备名额已满或版本发生冲突，请联系管理员。",
            408 | 500 | 502 | 503 | 504 => {
                return Err(Self {
                    message: "[DELIVERY_SERVICE] 工作台发行服务暂不可用，请稍后重试",
                    retry: true,
                })
            }
            _ => "[DELIVERY_SERVICE] 工作台发行服务返回异常，请稍后重试",
        };
        Err(Self::stop(message))
    }
}

impl Transport {
    pub(super) fn new() -> Result<Self, &'static str> {
        let origin = config()
            .map_err(|_| CONFIG)?
            .console
            .trim_end_matches('/')
            .to_owned();
        let client = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(180))
            .build()
            .map_err(|_| CONFIG)?;
        Ok(Self {
            client,
            origin,
            timeout: TIMEOUT,
            backoff: Duration::from_millis(500),
        })
    }

    async fn nonce(&self, token: &str) -> Result<String, Failure> {
        let response = self
            .client
            .post(format!("{}{BASE}/challenge", self.origin))
            .bearer_auth(token)
            .timeout(self.timeout)
            .send()
            .await
            .map_err(|e| Failure::network(CHALLENGE, e))?;
        let mut response = Failure::accept(CHALLENGE, response)?;
        // The 30 s deadline also covers a stalled body after HTTP 200.
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| Failure::network(CHALLENGE, e))?
        {
            if bytes.len() + chunk.len() > 65536 {
                return Err(Failure::stop(INVALID));
            }
            bytes.extend_from_slice(&chunk);
        }
        #[derive(serde::Deserialize)]
        struct Challenge {
            nonce: String,
        }
        let value: Challenge =
            serde_json::from_slice(&bytes).map_err(|_| Failure::stop(INVALID))?;
        if !valid(&value.nonce, 64) {
            return Err(Failure::stop(INVALID));
        }
        Ok(value.nonce)
    }

    pub(super) async fn signed(
        &self,
        token: &str,
        key: &Ed25519KeyPair,
        method: Method,
        path: &str,
        body: Vec<u8>,
    ) -> Result<Response, String> {
        diagnostics::network_context();
        let digest = hex(&Sha256::digest(&body));
        let mut retries = 0;
        loop {
            diagnostics::note(
                "http-start",
                format!("source={CHALLENGE}; attempt={}", retries + 1),
            );
            // One shared retry budget for both legs. Always sign a new nonce,
            // even if the previous signed GET failed before receiving headers.
            let failure = match self.nonce(token).await {
                Err(e) => e,
                Ok(nonce) => {
                    let signature =
                        key.sign(format!("{nonce}\n{method}\n{path}\n\n{digest}").as_bytes());
                    let mut req = self
                        .client
                        .request(method.clone(), format!("{}{path}", self.origin))
                        .bearer_auth(token)
                        .header("X-Distribution-Nonce", nonce)
                        .header("X-Distribution-Key", hex(key.public_key().as_ref()))
                        .header("X-Distribution-Proof", hex(signature.as_ref()))
                        .header("Content-Type", "application/json");
                    if path.contains("/package?tenant=") {
                        req = req.header("X-Distribution-Delivery", "oss-v1");
                    }
                    if !path.contains("/package") {
                        req = req.timeout(self.timeout);
                    }
                    diagnostics::note(
                        "http-start",
                        format!("source={DELIVERY}; attempt={}", retries + 1),
                    );
                    let result = req
                        .body(body.clone())
                        .send()
                        .await
                        .map_err(|e| Failure::network(DELIVERY, e))
                        .and_then(|response| Failure::accept(DELIVERY, response));
                    match result {
                        Ok(response) => return Ok(response),
                        // Activation can have committed even if its reply was lost.
                        Err(e) if method != Method::GET => return Err(e.message.into()),
                        Err(e) => e,
                    }
                }
            };
            if !failure.retry || retries == RETRIES {
                return Err(failure.message.into());
            }
            let delay = self.backoff * (1 << retries);
            retries += 1;
            diagnostics::note(
                "http-retry",
                format!("retry={retries}; delayMs={}", delay.as_millis()),
            );
            tokio::time::sleep(delay).await;
        }
    }
}

#[cfg(test)]
mod tests;

pub(super) const NOT_FOUND: &str = "当前渠道没有可安装的版本。";
