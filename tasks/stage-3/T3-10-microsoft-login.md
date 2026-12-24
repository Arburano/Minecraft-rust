# T3-10. Microsoft login and session tokens

- **Status:** blocked
- **Depends on:** T0-10
- **Owner:** agent (cloud) after T0-10

## Goal

Online play per [auth-and-assets.md](../../docs/architecture/auth-and-assets.md): login chain, our session JWT, real server certificates.

## Deliverables

- The login service and the client flow; refresh token in the OS secret store; servers verify only our JWT.
- Certificate verification for online servers (the offline path stays separate).

## Acceptance criteria

- [ ] Tests against a mock login server; no token in files or logs.

## Out of scope

Needs the approved Azure application and the lawyer's answer (T0-10).
