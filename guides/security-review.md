---
name: security-review
description: Audit code for vulnerabilities, or harden authentication, input handling, and secrets.
---
# Security review

1. **Map the attack surface**: entry points (HTTP handlers, CLI args, file and network input,
   IPC, deserialization), trust boundaries, and where secrets live.
2. **Trace untrusted data to sinks**: SQL and shell commands, file paths, templates and HTML,
   redirects, `eval`/reflection, deserializers, logs. Look for missing validation, encoding or
   parameterization at each hop.
3. **Check authorization on every action**, not just authentication at the edge; look for IDOR,
   missing ownership checks, and privilege changes.
4. **Secrets and crypto**: no hard-coded keys, no secrets in logs or errors, standard libraries
   only, constant-time comparison for tokens, secure randomness.
5. **Dependencies**: run the ecosystem's audit tool if the project already has it configured.
6. **Report** each issue with severity, `path:line`, a realistic exploit scenario, and a fix.
   Never run exploits against systems outside the workspace.
