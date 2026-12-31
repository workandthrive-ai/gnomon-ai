# gnomon

A bi-temporal knowledge graph for agentic AI systems, stored in plain Postgres. It records what was true in the world and what the system believed, each at any past instant.

## Language

### The graph

**Node**:
A stable identity for a noun the graph knows about. A Node never changes; what is known about it is held in **Statements** and read as **Versions**.
_Avoid_: Entity, vertex, thing

**Edge**:
A stable identity for a verb: a directed relationship between two Nodes. It joins the Nodes themselves, not one **Version** of them. Reads and **Search** report it only to a caller who can see both Nodes.
_Avoid_: Fact, relationship, relation, link

**Verb**:
The short phrase a root Edge records to say how its source relates to its target, such as "works at".
_Avoid_: relation type, predicate, label

**Version**:
What a **Node** or an **Edge** is believed to have been over one stretch of **Valid time**, as of one known-at instant. It is computed from **Statements** and has no identity.
_Avoid_: revision, snapshot, record

### The ontology

**Kind**:
A named class of Node or of Edge, declaring its properties and, for an Edge Kind, which Kinds it may join. A Kind may specialize one parent Kind and inherit what it declares. Every Ontology has a root Kind for Nodes and one for Edges.
_Avoid_: type, label, class, entity type

**Ontology**:
The Kinds of one Tenant and the hierarchy among them: the ones gnomon ships to every Tenant and the ones registered in that Tenant.
_Avoid_: schema, taxonomy

**Standing preference**:
Something a person asked an agent to keep doing, whatever the task. An agent follows it unless its instructions or the current message say otherwise.
_Avoid_: preference, instruction, rule, setting

### Time

**Valid time**:
When something was true in the world, as its source states it, not when the system learned it.
_Avoid_: event time, effective time

**Recorded time**:
When gnomon came to know something: when it received the **Episode**, or when it made the write if that Episode was no longer waiting to be processed. Only gnomon assigns it.
_Avoid_: transaction time, system time

**As-of read**:
A read of what gnomon believed at a chosen known-at instant about a chosen valid-at instant.
_Avoid_: time-travel query, point-in-time read

### Ending a belief

**Correction**:
A **Statement** that earlier ones were wrong, giving the right values over the time it states.
_Avoid_: Invalidation, update, fix

**End of validity**:
A **Statement** that something was true and stopped being true at an instant.
_Avoid_: Invalidation, expiry, close

**Retraction**:
A **Statement** that earlier ones were never true. It rejects each of them whole, and earlier **As-of reads** still show them.
_Avoid_: Invalidation, deletion, revocation

**Episode Retraction**:
The recorded finding that nothing an **Episode** stated ever held. From then on none of its **Statements** count, so belief reads as an **Erasure** of the Episode would leave it, while the Episode stays readable and earlier **As-of reads** are unchanged.
_Avoid_: soft delete, episode invalidation, revoking an Episode

### Sources and removal

**Episode**:
An immutable record of a source, such as a message, a document, an event or a person's edit. **Statements** come from an Episode that is evidence. One that is not, such as an agent's reply, is kept and read as background, and nothing is derived from it.
_Avoid_: document, source, input

**Statement**:
One thing an **Episode** says about a **Node** or an **Edge**, holding nothing the Episode did not say. A **Contribution**, **Correction**, **Retraction**, **End of validity**, **Bound statement** or **Replacement** is a Statement.
_Avoid_: claim, assertion, operation

**Note**:
An Episode an agent records on its own judgment, to remember something. It is evidence, ranked below what people say: its Authority is below zero. What the MCP `add_episode` tool records is a Note.
_Avoid_: memory, annotation

**Conversation**:
The ordered Episodes from one exchange with an agent. An Episode belongs to at most one Conversation, and need not belong to any.
_Avoid_: thread, session

**Speaker**:
Who said what an Episode records, as the consumer names them. It is not who recorded the Episode.
_Avoid_: author, actor, role

**Participant ID**:
An opaque ID an application gives for a person or an agent, so that gnomon knows who "I" is.
_Avoid_: user, account

**Reference time**:
When an Episode's source was produced, such as when a message was sent or a document was dated. It is not when gnomon recorded the Episode.
_Avoid_: timestamp, created at, event time

**Contribution**:
A **Statement** of a value for one property of a **Node** or an **Edge**, over the **Valid time** its **Episode** gave, if it gave one.
_Avoid_: claim, assertion, observation

**Bound statement**:
A **Statement** of where the **Valid time** of an earlier one begins or ends. It gives no value.
_Avoid_: bound, date fix, date statement

**Replacement**:
A **Statement** that one **Edge** replaced another, so the older one ends where the newer one starts.
_Avoid_: supersession, link

**Authority**:
The rank a consumer gives an **Episode**, used to choose between **Statements** that cannot both be true.
_Avoid_: rank, weight, priority, trust

**Citation**:
The link from a **Version** or a **Summary** to an **Episode** it was derived from, optionally naming the property and the place in the Episode.
_Avoid_: support, cites edge, provenance link, reference

**Erasure**:
Physical deletion of an **Episode**, **Node**, **Edge** or **Scope**, with every **Statement** that goes with it and every **Sentence** or **Summary** whose writer was given anything it removes, leaving no tombstone. Every read afterwards is computed from the Statements that remain, which is not the same as the Episode never having existed. Erasing a Scope can take several calls, and writes to it are refused until it finishes.
_Avoid_: delete, purge, hard delete

### Derived content

**Summary**:
Generated prose describing one **Node** as it stands now. It belongs to one **Scope** and cites only **Episodes** from that Scope.
_Avoid_: description, profile, digest

### Search

**Search**:
Finding the **Nodes**, **Edges**, **Summaries** and **Episodes** that match a query in current belief. A valid-at instant narrows it to what holds then, and without one it also finds what has ended or not yet started.
_Avoid_: retrieval, lookup, query

**Passage**:
A part of an Episode's content that Search matches and Context shows. A short Episode is one Passage.
_Avoid_: chunk, snippet

**Context**:
The **Search** results, linked facts and reads the **Pipeline** selects for a model within a token budget, returned as typed rows and as text in a chosen format.
_Avoid_: prompt, payload, retrieval result

**Sentence**:
A plain-language sentence stating what one **Edge** says for one set of values, written by the **Pipeline** and used by **Search**. It leaves out **Valid time**.
_Avoid_: Fact, gloss, description

**Alias**:
A name a **Node** is known by, used in **Resolution**. It has no **Valid time**. A Node is known by every name its **Episodes** state, until a **Retraction** removes one.
_Avoid_: synonym, label, handle

**Resolution**:
Matching a mention in an Episode to a Node the graph already has. Nodes never merge: when two Nodes prove to be one thing, a `same_as` Edge says so, and a `different_from` Edge records that two are not.
_Avoid_: entity resolution, linking, dedup

### Isolation

**Tenant**:
The unit of isolation: one customer's graph, isolated from every other Tenant's. A single-tenant deployment has exactly one, the default Tenant, and callers never name it.
_Avoid_: organization, account, workspace

**Scope**:
An opaque key below the Tenant that partitions a Tenant's graph, of 1 to 1,024 bytes. gnomon gives it no meaning of its own.
_Avoid_: namespace, tier, partition

### Parts of gnomon

**Store**:
The part of gnomon that holds the graph and enforces its guarantees in Postgres. It makes no model calls.
_Avoid_: core, engine, database

**Pipeline**:
The part of gnomon that turns **Episodes** into **Statements** with model calls, writing through the **Store** as any other caller would.
_Avoid_: ingestion, extractor, engine

**Operation**:
One named call of the API, such as `add_episode` or `search`, with one request type and one response type. Every Surface that exposes it serves it under the same name.
_Avoid_: endpoint, method, tool, route

**Surface**:
One way to reach the **Operations**: the Rust API, HTTP, MCP or the Node binding. A Surface may expose only some Operations, as MCP does.
_Avoid_: transport, interface, frontend

### Observing gnomon

**Usage**:
What the model calls of one **Pipeline** stage, `maintain` run or `context` call used, counted by model: calls, input tokens, output tokens and the cost the provider reported.
_Avoid_: spend, metering, billing record

**Telemetry**:
What gnomon sends out of a call besides its response: logs, spans, metrics and events. It never holds an **Episode**'s text, a token, a claim or a name a consumer chose, such as a **Scope**.
_Avoid_: observability data, diagnostics
