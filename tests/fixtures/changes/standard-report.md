# Contract change report

b54f2a0092bc55393e8881da3c201e051bfcfc40 (b54f2a0) → 43be350ef8b7647b0605d8d16062f7e5bd63ccbd (43be350) · engine `nasca`

spec: `openapi.yaml`

**Summary:** 1 breaking · 0 non-breaking · 0 review · operations +0 / -0 / ~0

> warning: the configured vimanam binary was not found; install vimanam with the `diff` subcommand, pass --vimanam PATH, or set NASCA_VIMANAM_BIN (using Nasca's own diff)

## Breaking (1)

- **BREAKING** schema_property_removed at `/components/schemas/User/properties/email`
  - before: `email: type=string`
  - previous evidence: `observed:12` at `src/users.rs:18` (`/components/schemas/User/properties/email`)
  - current evidence: none stored
  - affected operations: `GET /users`
