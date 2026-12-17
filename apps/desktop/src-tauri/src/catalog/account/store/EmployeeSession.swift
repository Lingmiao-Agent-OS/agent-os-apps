// Only the enclave-wrapped representation of the recipient key is serialized.
// The ephemeral sender private key is discarded. No Keychain item is created.
import CryptoKit
import Foundation
import Security

private let context = Data("com.lingmiaoai.cloudcli.shell/employee/session-v1".utf8)
private typealias Recipient = SecureEnclave.P256.KeyAgreement.PrivateKey
private enum StorageError: Error { case unavailable }

private struct Envelope: Codable {
    let recipient: Data
    let sender: Data
    let sealed: Data

    private static func key(_ privateKey: Recipient, _ peer: P256.KeyAgreement.PublicKey) throws -> SymmetricKey {
        let secret = try privateKey.sharedSecretFromKeyAgreement(with: peer)
        return secret.hkdfDerivedSymmetricKey(using: SHA256.self, salt: context,
                                             sharedInfo: peer.x963Representation, outputByteCount: 32)
    }

    static func encrypt(_ plain: Data) throws -> Data {
        guard let policy = SecAccessControlCreateWithFlags(nil,
              kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly, .privateKeyUsage, nil) else {
            throw StorageError.unavailable
        }
        let recipient = try Recipient(accessControl: policy)
        let sender = P256.KeyAgreement.PrivateKey().publicKey
        let key = try Self.key(recipient, sender)
        guard let box = try AES.GCM.seal(plain, using: key, authenticating: context).combined else {
            throw StorageError.unavailable
        }
        return try JSONEncoder().encode(Envelope(recipient: recipient.dataRepresentation,
                                                sender: sender.x963Representation, sealed: box))
    }

    func decrypt() throws -> Data {
        let privateKey = try Recipient(dataRepresentation: recipient)
        let peer = try P256.KeyAgreement.PublicKey(x963Representation: sender)
        return try AES.GCM.open(AES.GCM.SealedBox(combined: sealed),
                                using: Self.key(privateKey, peer), authenticating: context)
    }
}

@_cdecl("lm_employee_enclave_available")
public func enclaveAvailable() -> Int32 { SecureEnclave.isAvailable ? 1 : 0 }

@_cdecl("lm_employee_crypt")
public func employeeCrypt(_ seal: Int32, _ source: UnsafePointer<UInt8>, _ count: Int,
                          _ dest: UnsafeMutablePointer<UInt8>, _ capacity: Int) -> Int {
    guard SecureEnclave.isAvailable, count > 0 else { return 0 }
    do {
        let input = Data(bytes: source, count: count)
        let output: Data
        if seal != 0 {
            output = try Envelope.encrypt(input)
        } else {
            output = try JSONDecoder().decode(Envelope.self, from: input).decrypt()
        }
        guard !output.isEmpty, output.count <= capacity else { return 0 }
        output.copyBytes(to: dest, count: output.count)
        return output.count
    } catch {
        // Do not surface framework errors containing data to logs or the WebView.
        return 0
    }
}
