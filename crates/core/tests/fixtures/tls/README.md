# Loopback TLS fixture

`ca/root.pem` is a private test CA. It signs `loopback.pem`, a server certificate valid only for `127.0.0.1`. The CA and server certificate use P-256 keys and are valid from 2000 to 2099 so the test does not depend on when it runs.

`loopback-key.pem` is a test-only private key. Do not reuse the key or install the CA in a system trust store. The CA private key is not kept.
