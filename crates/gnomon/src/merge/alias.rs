//! The Aliases of a Node ("Aliases" in `RULES.md`).

use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::statement::StatementId;

use super::{About, Rank};

/// An Alias statement.
pub(super) struct Alias<'a> {
    pub(super) id: StatementId,
    pub(super) rank: Rank,
    /// As the Episode spells it.
    pub(super) name: &'a str,
}

/// What is equal for two spellings of one Alias.
fn folded(name: &str) -> String {
    name.trim().to_lowercase()
}

impl About<'_> {
    /// Each Alias once, as the highest-ranked statement of it that is not
    /// rejected spells it.
    pub(super) fn aliases(&self) -> BTreeSet<String> {
        let mut highest: BTreeMap<String, &Alias> = BTreeMap::new();
        for alias in self.aliases_not_rejected() {
            let spelling = highest.entry(folded(alias.name)).or_insert(alias);
            if alias.rank > spelling.rank {
                *spelling = alias;
            }
        }
        (highest.into_values())
            .map(|alias| alias.name.trim().to_owned())
            .collect()
    }

    /// The Alias statements of this name that are not rejected.
    pub(super) fn statements_of_alias(&self, name: &str) -> BTreeSet<StatementId> {
        let name = folded(name);
        (self.aliases_not_rejected())
            .filter(|alias| folded(alias.name) == name)
            .map(|alias| alias.id)
            .collect()
    }

    fn aliases_not_rejected(&self) -> impl Iterator<Item = &Alias<'_>> {
        (self.aliases.iter()).filter(|alias| !self.is_retracted(alias.id, alias.rank))
    }
}
