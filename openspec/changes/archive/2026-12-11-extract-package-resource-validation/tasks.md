# Tasks

## 1. Resource module

- [x] 1.1 Extract the resource dispatcher, scope, and format checks into `validation::resources`. Move the direct format tests with their helpers. Compare the moved bodies with the originals and verify both public validation entry points still invoke the same checks in the same order.

## 2. Verification

- [x] 2.1 Run `cargo test --locked`, `cargo build --release --locked`, and `openspec validate extract-package-resource-validation --strict`.
