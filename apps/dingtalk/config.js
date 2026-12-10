// Fill in approved HTTPS CloudCLI endpoints after tenant/domain verification.
// Never include credentials, tokens, production project/session data or app secrets.
module.exports = {
  allowedOrigins: [],
  connections: []
  // Example structure (not a real service):
  // allowedOrigins: ['https://cloudcli.example.com'],
  // connections: [{ id: 'dev', name: '开发服务器', url: 'https://cloudcli.example.com/' }]
};
