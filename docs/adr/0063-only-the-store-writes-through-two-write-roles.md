---
status: accepted
---

# Only the Store writes, through two write roles

The Store writes through two roles, one for calls as an end user and one for calls as a worker. It switches to one inside its own transaction. They are granted to the Store's login role and to no caller role, and every write function, the four Erasures and Kind registration included, can be executed only through them. Raw SQL writes are not supported. Raw SQL reads stay as they are. We chose this because belief is computed in Rust (ADR-0062): a caller who could save it could change what others read, with no Episode to retract or erase, and a read at a past known-at would disagree with what people had read.

It will replace ADR-0009, which describes the code on `main` until the new core takes over.

## The roles

- The write roles get `EXECUTE` on `SECURITY DEFINER` functions owned by no-login roles that cannot bypass row-level security. They get no write privilege on any table. Read functions stay `SECURITY INVOKER`. Every function pins a search path that ends in `pg_temp`.
- Statement, belief and Search rows have the row-level security graph rows have: a read needs a readable Scope, a write a writable one, and an Erasure checks the Tenant.
- The function that saves belief checks the Tenant, a writable Scope and that the Scope's lock is held. It does not check the merge result.
- Ordinary writes are granted to both roles. Kind registration is granted to the worker role by default. Erasure is granted to neither until a deployment chooses.
- A worker's claims keep exactly one Scope. A function that takes an Episode returns names, Aliases and Summaries from the Scopes stored on that Episode, without checking access to them again, and a `same_as` endpoint may be in one of them.
- Every write function refuses an isolation level above READ COMMITTED (ADR-0026).
- No cleanup waits for commit. Each write and Erasure function does its own before it returns, so no deferred trigger reads claims that a caller could change (ADR-0056).

## Considered options

- Callers executing the write functions, as before. There would have to be a second merge in SQL to check what they save.
- Table privileges for the write roles. An Erasure reaches every Scope of a Tenant and is granted on its own, so it would stay a function, and there would be two mechanisms.
- One write role. A deployment could then not give end users and workers different rights to erase or register.

## Consequences

- A consumer that writes by raw SQL has to use a Surface or the Rust Store. We assume none does.
- A named Scope cannot be put in a worker's claims to read it, because `writable_scopes()` returns `allowed_scopes()` by default and the Scope would become writable.
- ADR-0024 still does not defend against the login role itself.
