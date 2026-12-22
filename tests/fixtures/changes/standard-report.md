# Contract change report

main (aaaaaaa) → HEAD (bbbbbbb) · engine `nasca`

spec: `openapi.yaml`

**Summary:** 1 breaking · 0 non-breaking · 0 review · operations +0 / -0 / ~0

> warning: no evidence

## Breaking (1)

- **BREAKING** schema_property_removed at `/components/schemas/User/properties/email`
  - before: `email: type=string`
  - previous evidence: `observed:12` at `src/users.rs:18` (`/components/schemas/User/properties/email`)
  - current evidence: none stored
  - affected operations: `GET /users`
