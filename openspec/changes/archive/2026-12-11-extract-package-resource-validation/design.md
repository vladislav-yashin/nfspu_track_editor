# Design

## Context

Track, circuit, and distributable validation use the same resource dispatcher. The dispatcher selects required files and the FSH profile before passing findings to the shared report builder. Gameplay checks separately read EDG, CRP, SCN, and racing-line data for geometric validation.

## Goals / Non-Goals

- Give resource presence and file-format checks one private module boundary.
- Keep gameplay, registration, and diagnostic aggregation in the parent module.

## Decisions

Move `ResourceScope`, `check_resources`, and its format-specific helpers and local limits into `validation::resources`. The parent keeps control over when the dispatcher runs. It imports the dispatcher and scope, and the child uses the parent's `Builder` and `Diagnostic`. Keep tests of the validation entry points in the parent and move direct format tests with their helpers, so the individual checks stay private.

## Risks / Trade-offs

The three scopes differ in required scenes and the FSH profile. Preserve the dispatcher and format checks verbatim apart from visibility, and run the existing tests for resource diagnostics, package validation, and Enhanced export.
