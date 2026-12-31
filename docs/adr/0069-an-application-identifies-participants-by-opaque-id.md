---
status: accepted
---

# An application identifies participants by an opaque ID

An Episode may carry a participant ID for its Speaker and one for whom it was recorded, and a Context request may carry one for who is asking. The ID is an opaque string the application chooses, unique within a Tenant. Each Scope holds at most one Node for each ID. We chose this because a name does not say who "I" is: two people with one name became one Node, and a question saying "my" did not find the asker's facts, since their name is on hundreds of them.

## Rules

- Only the application sets the ID. gnomon never takes it from a model, MCP tools accept none, and the server reads none from claims. Over MCP the database takes `gnomon.user_id()` as the asker of a Context call and as the recorded-for of a Note. Anyone who may record in a Scope may name any participant there.
- The ID is fixed on the Episode and comes with a name. A later, different name is an Alias.
- Extraction makes the Node when it processes the first evidence Episode with the ID in that Scope, whether or not a fact is about them. From then on the ID finds it with no name match and no model call. The application may state its Kind.
- The binding is computed from the Episodes that remain, so erasing them leaves the ID nowhere.
- "I" is the Speaker unless the text is someone else's words, such as a quotation or a forwarded message. With no Speaker, no Node is made for "I". A Note's Speaker is the agent, and "the user" in it is the recorded-for participant.
- An older Node with the same name is never given the ID. Ordinary Resolution judges it once and writes `same_as` only if sure. Resolution never joins two Nodes with different IDs.
- Context treats the asker's Nodes in every readable Scope as one, with no stored link.
- Erasing a user erases their private Scopes (ADR-0033). Their Nodes in shared Scopes stay until the application looks them up by ID and erases them.

## Considered options

- Matching the Speaker's name, with no ID.
- Taking the ID from the claims on a write. A backend records for many people under one set of claims.
- A merge operation, or a list of extra IDs on a Node. An ordinary `same_as` covers one person with two IDs.

## Consequences

- An application has to choose stable IDs.
- A wrong ID puts one person's facts on another's Node, and only a Correction or Erasure undoes it.
