# Changelog

## Unreleased

### Added

- Add persistent store and CLI over the component model (2026-12-06, `1b5e7e4`)

### Fixed

- mutex poison recovery via into_inner (2026-12-08, `fc7bd47`)
- duration_since(UNIX_EPOCH).unwrap() -> unwrap_or_default (pre-epoch clock safety) (2026-12-08, `9b6e1f8`)

### Changed

- user-quota: userspace per-user usage accounting + soft/hard limits (2026-12-07, `fe57e66`)
- Update wiki: Standardize format with AAA pattern, principles, architecture (2026-11-22, `972f186`)
