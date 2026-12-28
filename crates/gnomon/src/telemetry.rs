//! Which events and spans Telemetry takes (ADR-0051): gnomon's own, and
//! those of a dependency that is let in by name. The server's filter and the
//! tests' capture both read it from here, so a dependency's event that
//! reaches the log is one the capture checks.

use tracing::Level;

/// The dependency targets let in, each with the most verbose level it is let
/// in at. A target covers its modules, `name::...`, and nothing else.
///
/// It is empty. Add a target only after reading what its events and spans
/// carry at every level up to the one given, and record both in ADR-0051.
pub const DEPENDENCY_TARGETS: &[(&str, Level)] = &[];

/// Whether an event or a span is gnomon's, by its target or by the module
/// that emits it.
pub fn is_gnomons(target: &str, module_path: Option<&str>) -> bool {
    target.starts_with("gnomon") || module_path.is_some_and(|m| m.starts_with("gnomon"))
}

/// Whether Telemetry takes an event or a span: gnomon's at every level, and
/// a dependency's when `dependencies` lets its target in at its level.
pub fn admits(
    dependencies: &[(&str, Level)],
    target: &str,
    module_path: Option<&str>,
    level: Level,
) -> bool {
    is_gnomons(target, module_path)
        || dependencies.iter().any(|&(name, most)| {
            // A level that is more verbose compares greater.
            level <= most
                && target
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &[(&str, Level)] = &[("driver", Level::WARN)];

    fn dependency(target: &str, level: Level) -> bool {
        admits(LIST, target, Some(target), level)
    }

    #[test]
    fn a_target_that_is_not_listed_is_dropped_at_every_level() {
        for level in [
            Level::ERROR,
            Level::WARN,
            Level::INFO,
            Level::DEBUG,
            Level::TRACE,
        ] {
            assert!(!dependency("other", level), "{level}");
        }
    }

    #[test]
    fn a_listed_target_is_let_in_up_to_its_level_with_its_modules() {
        assert!(dependency("driver", Level::ERROR));
        assert!(dependency("driver", Level::WARN));
        assert!(dependency("driver::pool", Level::WARN));
        assert!(!dependency("driver", Level::INFO));
        assert!(!dependency("driver_macros", Level::ERROR));
        assert!(!dependency("a::driver", Level::ERROR));
    }

    #[test]
    fn gnomons_own_is_let_in_at_every_level_by_target_or_by_module() {
        assert!(admits(&[], "gnomon::pipeline::usage", None, Level::TRACE));
        assert!(admits(&[], "gnomon_server::app", None, Level::TRACE));
        assert!(admits(&[], "audit", Some("gnomon::pipeline"), Level::TRACE));
        assert!(!admits(&[], "audit", None, Level::ERROR));
        assert!(!admits(
            &[],
            "sqlx::query",
            Some("sqlx::query"),
            Level::ERROR
        ));
    }
}
