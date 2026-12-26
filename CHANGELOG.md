# Changelog

## 0.2.0

### Changed

- `Halt` when any one budget is used up, not only when all are.
- Throttling depends on the share used (75%, 90%).
- Windows renew after 1, 7 and 30 days.
- `checker()` is replaced by `used()` and `remaining()`.
- `warmup_records` now defaults to 0 and only delays throttling.

### Fixed

- Any spend could throttle, and the suggestion could be a dearer model.
- A restored guard lost its tolerance.
- A limit that is not a number never halted.
