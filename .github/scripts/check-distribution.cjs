// Compare the public profile to the independently verified gateway configuration.
// Update fingerprints with the gateway when rotating signing keys.
const { createHash } = require('node:crypto')
const { readFileSync } = require('node:fs')
const approved = new Map([
  ['stable-57a7eb5187800579', '57a7eb5187800579d7d91d376d88bf024fa9d48c934cf7894344f8f8b26c992b'],
  ['pilot-4076eac1f5b9', '4076eac1f5b96c71d729def5bd515ae6dbf681ee77880937dc7cee8696fd9e18'],
])

const raw = process.env.LINGMIAO_DISTRIBUTION
if (!raw) throw new Error('Missing LINGMIAO_DISTRIBUTION on main')
let profile
try {
  profile = JSON.parse(raw)
} catch {
  throw new Error('Invalid distribution profile JSON')
}

if (!profile || Object.keys(profile).sort().join(',') !== 'console,issuer,keys' ||
    profile.issuer !== 'https://auth.agent-os.lingmiaoai.com/realms/agent-os' ||
    profile.console !== 'https://console.agent-os.lingmiaoai.com' ||
    !profile.keys || Object.keys(profile.keys).length !== approved.size) {
  throw new Error('Unexpected public distribution profile')
}
const seen = new Set()
for (const [id, digest] of approved) {
  const key = profile.keys[id]
  if ((id.startsWith('stable-') && id !== 'stable-' + digest.slice(0, 16)) ||
      seen.has(key) || typeof key !== 'string' || !/^[a-f0-9]{64}$/.test(key) ||
      createHash('sha256').update(key).digest('hex') !== digest) {
    throw new Error('Distribution key fingerprint mismatch')
  }
  seen.add(key)
}
if (process.argv[2]) {
  if (!readFileSync(process.argv[2]).includes(Buffer.from(raw))) {
    throw new Error('Verified distribution profile missing from packaged executable')
  }
  console.log('Packaged executable contains the verified distribution profile.')
} else {
  console.log('Verified distribution origins and public key fingerprints.')
}
