//! Persona persistence: append, replace, backup and the size ceiling.

use std::path::PathBuf;

use feilian_config::{PERSONA_MAX_CHARS, PersonaMode, write_persona_in};

struct Home {
    path: PathBuf,
}

impl Home {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "feilian-persona-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&path).unwrap_or_else(|error| panic!("home: {error}"));
        Self { path }
    }

    fn read(&self) -> String {
        std::fs::read_to_string(self.path.join("persona.md")).unwrap_or_default()
    }

    fn backups(&self) -> usize {
        std::fs::read_dir(self.path.join("persona.history"))
            .map(std::iter::Iterator::count)
            .unwrap_or(0)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn append_adds_a_paragraph_and_replace_starts_over() {
    let home = Home::new("modes");

    write_persona_in(&home.path, "Speak plainly.", PersonaMode::Append).expect("first");
    write_persona_in(&home.path, "Keep replies short.", PersonaMode::Append).expect("second");
    assert_eq!(home.read().trim(), "Speak plainly.\n\nKeep replies short.");

    write_persona_in(&home.path, "Only the new voice.", PersonaMode::Replace).expect("replace");
    assert_eq!(home.read().trim(), "Only the new voice.");
}

#[test]
fn every_edit_keeps_the_previous_version() {
    // The agent can rewrite its own persona from a conversation, so an edit must be
    // recoverable: that is the difference between a mistake and a loss.
    let home = Home::new("backup");

    write_persona_in(&home.path, "first", PersonaMode::Append).expect("first");
    assert_eq!(
        home.backups(),
        0,
        "nothing to back up before the first edit"
    );

    write_persona_in(&home.path, "second", PersonaMode::Replace).expect("second");
    assert_eq!(home.backups(), 1);
}

#[test]
fn the_size_ceiling_stops_a_runaway_document() {
    let home = Home::new("cap");
    let huge = "x".repeat(PERSONA_MAX_CHARS + 1);

    let error = write_persona_in(&home.path, &huge, PersonaMode::Replace)
        .expect_err("over the ceiling must fail");
    assert!(error.to_string().contains("over the"));
    assert_eq!(
        home.read(),
        "",
        "a rejected write leaves the file untouched"
    );
}

#[test]
fn empty_text_is_refused() {
    let home = Home::new("empty");
    assert!(write_persona_in(&home.path, "   \n ", PersonaMode::Append).is_err());
}
