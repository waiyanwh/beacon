# Security

Please report vulnerabilities privately through [GitHub's security advisories](https://github.com/waiyanwh/beacon/security/advisories/new) rather than a public issue. You'll get a reply within a few days.

Beacon is designed for a single owner on their own server:

- Platform tokens are encrypted at rest with XChaCha20-Poly1305; the key lives outside the database (`data/secret.key` or `BEACON_MASTER_KEY`).
- The password is hashed with Argon2id; failed logins are rate-limited per IP and globally.
- State-changing requests from the browser must come from the same origin.
- API keys are stored as SHA-256 hashes and only work on `/mcp` and `/api/v1/*`.
