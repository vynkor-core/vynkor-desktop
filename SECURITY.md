# Security policy

## Supported versions

The newest release. Fixes are not carried back to older ones.

## Reporting a vulnerability

Do not open a public issue. Use **Security → Report a vulnerability** on this
repository. Say which version or commit, how to reproduce it and what an
attacker gets. We answer within 48 hours, aim to ship a fix within 14 days and
credit you unless you prefer otherwise.

## Scope

In scope: joining or controlling a host without a valid pairing, reading
credentials (`desktop.local.yaml`, `account.json`, plugin keys) as another user,
getting past an approval or a device's grants, installing a plugin whose
signature or checksum does not match, a home screen block reaching beyond the
actions it was given.

Out of scope: what a program already running as the same user can do, plugins on
macOS having that user's rights (there is no sandbox there), social
engineering.

Problems in the kernel or a plugin belong to
[vynkor](https://github.com/vynkor-core/vynkor/security) or
[vynkor-plugins](https://github.com/vynkor-core/vynkor-plugins/security).
