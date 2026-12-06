## Summary

<!-- What does this change and why? Link the issue if there is one. -->

## Checklist

- [ ] Tools stay read-only; no shell invocation; repository paths go through `resolve_repo_path`
- [ ] `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --locked` pass
- [ ] `python scripts/smoke_test.py` passes against a release build
- [ ] Tool changes update `src/schemas.rs`, the skill (`SKILL.md`, `references/error-codes.md`), the README tool table, and `CHANGELOG.md`
- [ ] Commits follow Conventional Commits (`type(scope): summary`)
