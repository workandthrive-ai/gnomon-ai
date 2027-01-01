---
status: accepted
---

# Mutation testing is removed, and each ticket applies one named mutation by hand

We removed mutation testing: `cargo-mutants`, the SQL mutation script, the coverage map and its scripts, the two lists of accepted survivors and the `mutants` CI job. It found weak tests, and the sweeps of the SQL functions led to fixes for three writes that the Store refused wrongly or with the wrong error (#234, #259, #266). Since then, 12 `fix` commits on `main` mention a mutant or a survivor in their bodies. They do so for a change's tests, its accept-list entries or the mutation scripts, and never as what found the bug. Against that, it cost a set of scripts to keep working, two accept lists, a committed coverage map, a CI job and a run on every ticket that changed auth, Erasure or grants. This supersedes ADR-0027 and amends ADR-0020 and ADR-0031.

A passing suite still says nothing about whether its tests would fail on a bug. So each ticket applies one named mutation to the finished code by hand and reports the failing run (`docs/agents/orchestration.md`). It shows that the ticket's test catches the bug the ticket described, and it needs no tooling. Tests written to kill mutants stay.

## Considered options

- Keeping the narrow rule ADR-0027 ended with, under which a ticket runs it only when it changes auth, Erasure or grants, where a missed bug leaks across a Tenant or Scope or keeps erased data. Few tickets would run it, but the scripts, the accept lists, the map and the job would all need upkeep.
- Keeping only the CI job, on request. It reads the scripts, the accept lists and the map, so all of them would still need upkeep.

## Consequences

- A weak test, or a bug like those three, that only a mutation run would show goes unnoticed, in auth, Erasure and grants too.
- The rule that a test expecting a failure asserts its variant or code is now in `CODING_STANDARDS.md`. The lints that enforce it stay.
- `gnomon-model` is no longer mutated. Its properties and the comparison with the database check it (ADR-0031).
- The test harness no longer reads migration files from `GNOMON_TEST_MIGRATIONS_DIR`, which only the SQL mutation script set.
