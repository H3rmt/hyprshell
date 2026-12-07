use super::HYPRSHELL_BIND_DESCRIPTION_PREFIX;
use anyhow::{Context, ensure};
use hyprland::data::Bind;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Chord {
    pub modmask: u16,
    pub key: String,
}

impl Chord {
    fn from_bind(bind: &Bind) -> anyhow::Result<Self> {
        ensure!(
            bind.modmask & !(1 | 4 | 8 | 64) == 0,
            "Cannot safely remove Hyprshell binding with unsupported modifier mask {}",
            bind.modmask
        );
        ensure!(
            bind.keycode == 0
                && !bind.key.is_empty()
                && bind
                    .key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
            "Cannot safely remove Hyprshell binding with ambiguous key {:?} (code {})",
            bind.key,
            bind.keycode
        );
        Ok(Self {
            modmask: bind.modmask,
            key: bind.key.to_ascii_lowercase(),
        })
    }

    fn matches(&self, bind: &Bind) -> bool {
        bind.modmask == self.modmask && self.key.eq_ignore_ascii_case(&bind.key)
    }
}

fn owned(bind: &Bind) -> bool {
    bind.description
        .starts_with(HYPRSHELL_BIND_DESCRIPTION_PREFIX)
}

fn plan(binds: &[Bind]) -> anyhow::Result<Vec<Chord>> {
    let mut chords = Vec::new();
    for bind in binds.iter().filter(|bind| owned(bind)) {
        let chord = Chord::from_bind(bind)?;
        for other in binds {
            if other.modmask != chord.modmask {
                continue;
            }
            ensure!(
                other.keycode == 0 && !other.key.is_empty(),
                "Refusing Hyprshell cleanup: ambiguous keycode/catch-all binding with modifier mask {} in submap {:?}; no bindings were removed. Resolve the conflict or start a fresh session manually",
                chord.modmask,
                other.submap
            );
            ensure!(
                !chord.matches(other) || owned(other),
                "Refusing Hyprshell cleanup: {} + {} is shared with an unowned binding in submap {:?}; no bindings were removed. Resolve the conflict or start a fresh session manually",
                chord.modmask,
                chord.key,
                other.submap
            );
        }
        if !chords.contains(&chord) {
            chords.push(chord);
        }
    }
    Ok(chords)
}

pub(super) fn remove(
    mut snapshot: impl FnMut() -> anyhow::Result<Vec<Bind>>,
    mut unbind: impl FnMut(&Chord) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut expected = snapshot().context("Unable to read bindings before Hyprshell cleanup")?;
    let chords = plan(&expected)?;
    for chord in chords {
        ensure!(
            snapshot()? == expected,
            "Binding table changed during Hyprshell cleanup; refusing further removals. Retry when configuration changes have finished"
        );
        unbind(&chord).context("Hyprshell binding removal failed; stopping cleanup")?;
        expected.retain(|bind| !chord.matches(bind));
        ensure!(
            snapshot()? == expected,
            "Unexpected binding table after Hyprshell cleanup; refusing further removals"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn binding(key: &str, submap: &str, owned: bool) -> Bind {
        Bind {
            locked: false,
            mouse: false,
            release: false,
            repeat: false,
            modmask: 4,
            submap: submap.into(),
            key: key.into(),
            keycode: 0,
            dispatcher: "function: 0x123456".into(),
            arg: String::new(),
            description: if owned {
                format!("{HYPRSHELL_BIND_DESCRIPTION_PREFIX}test")
            } else {
                "desktop callback".into()
            },
        }
    }

    #[test]
    fn duplicate_owned_bindings_are_removed_once_across_submaps() {
        let desktop = binding("c", "desktop", false);
        let table = RefCell::new(vec![
            binding("Tab", "", true),
            binding("TAB", "other", true),
            desktop.clone(),
        ]);
        let removed = RefCell::new(Vec::new());
        for _ in 0..2 {
            remove(
                || Ok(table.borrow().clone()),
                |chord| {
                    removed.borrow_mut().push(chord.key.clone());
                    table.borrow_mut().retain(|bind| !chord.matches(bind));
                    Ok(())
                },
            )
            .expect("cleanup should succeed");
        }
        assert_eq!(*removed.borrow(), vec!["tab"]);
        assert_eq!(*table.borrow(), vec![desktop]);
    }

    #[test]
    fn any_shared_chord_conflict_prevents_all_removals() {
        for submap in ["", "other"] {
            let table = vec![
                binding("grave", "", true),
                binding("Tab", "", true),
                binding("TAB", submap, false),
            ];
            let error = remove(
                || Ok(table.clone()),
                |_| panic!("must preflight all chords"),
            )
            .expect_err("must refuse conflict");
            assert!(error.to_string().contains("shared with an unowned binding"));
        }
    }

    #[test]
    fn untracked_bindings_are_not_claimed_or_executed() {
        let table = vec![binding("Tab", "", false)];
        remove(
            || Ok(table.clone()),
            |_| panic!("must not remove untracked bindings"),
        )
        .expect("nothing to remove");
    }

    #[test]
    fn unknown_modifier_bits_are_not_silently_dropped() {
        let mut bind = binding("Tab", "", true);
        bind.modmask |= 2;
        assert!(plan(&[bind]).is_err());
    }

    #[test]
    fn ambiguous_and_unsafe_keys_fail_closed() {
        for key in ["", "code:23", "Tab\"", "Tab\\", "Tab\n", "Tab + c"] {
            assert!(plan(&[binding(key, "", true)]).is_err(), "{key:?}");
        }
        for keycode in [0, 23] {
            let mut ambiguous = binding("", "other", false);
            ambiguous.keycode = keycode;
            assert!(plan(&[binding("Tab", "", true), ambiguous]).is_err());
        }
    }

    #[test]
    fn changed_snapshot_aborts_before_unbinding() {
        let mut calls = 0;
        let error = remove(
            || {
                calls += 1;
                let mut table = vec![binding("Tab", "", true)];
                if calls > 1 {
                    table.push(binding("Tab", "new", false));
                }
                Ok(table)
            },
            |_| panic!("must not unbind after table changes"),
        )
        .expect_err("must refuse change");
        assert!(error.to_string().contains("table changed"));
    }

    #[test]
    fn removal_failure_stops_without_retry_or_registration() {
        let table = vec![binding("Tab", "", true), binding("grave", "", true)];
        let mut calls = 0;
        assert!(
            remove(
                || Ok(table.clone()),
                |_| {
                    calls += 1;
                    anyhow::bail!("IPC failure")
                }
            )
            .is_err()
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn unexpected_removal_result_stops_remaining_cleanup() {
        let table = vec![binding("Tab", "", true), binding("grave", "", true)];
        let mut calls = 0;
        let error = remove(
            || Ok(table.clone()),
            |_| {
                calls += 1;
                Ok(())
            },
        )
        .expect_err("must verify result");
        assert_eq!(calls, 1);
        assert!(error.to_string().contains("Unexpected binding table"));
    }
}
