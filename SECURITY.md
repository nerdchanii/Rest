# Security policy

## Reporting a vulnerability

Please report it privately through GitHub: open the repository's **Security** tab and choose **Report a vulnerability**. Do not open a public issue.

Include what you can of:

- the affected crate and version
- the smallest code or request that shows the problem
- what an attacker gains

## Supported versions

Rest.rs is before 1.0: fixes go into the latest release only.

## What counts

Rest.rs is meant to be safe with default settings on the open internet. Examples of problems we want to hear about:

- reading files outside a served directory
- a request that crashes or stalls the server, or makes it use unbounded memory
- bypassing a guard, the rate limiter, or a body limit
- accepting a forged or expired token or session
- header, cookie or event-stream injection
