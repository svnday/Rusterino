//! The colors chosen for tab groups. The groups' names are in the window
//! layout, which the settings dialog's Cancel doesn't put back, so Cancel
//! leaves the colors alone too.

use chatterino_core::layout::Window;
use chatterino_core::tab_groups;
use chatterino_settings::{Settings, keys};

/// Gives the group `name` a color, or with `None` its automatic one.
pub fn set(settings: &mut Settings, name: &str, color: Option<&str>) {
    settings.change_for_good(|s| {
        let saved = s.get(&keys::TAB_GROUP_COLORS);
        s.set(
            &keys::TAB_GROUP_COLORS,
            tab_groups::with_group_color(&saved, name, color),
        );
    });
}

/// The group `from` is now called `to` in `windows`: its color goes along.
pub fn rename(settings: &mut Settings, from: &str, to: &str, windows: &[Window]) {
    settings.change_for_good(|s| {
        let saved = s.get(&keys::TAB_GROUP_COLORS);
        s.set(
            &keys::TAB_GROUP_COLORS,
            tab_groups::rename_group_color(&saved, from, to, windows),
        );
    });
}

/// Forgets the colors of groups that are in none of `windows` any more.
pub fn forget_ended(settings: &mut Settings, windows: &[Window]) {
    let saved = settings.get(&keys::TAB_GROUP_COLORS);
    if tab_groups::colors_in_use(&saved, windows) == saved {
        return;
    }
    settings.change_for_good(|s| {
        let saved = s.get(&keys::TAB_GROUP_COLORS);
        let new = tab_groups::colors_in_use(&saved, windows);
        s.set(&keys::TAB_GROUP_COLORS, new);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_in_the_settings_leaves_the_colors() {
        let mut settings = Settings::in_memory();
        set(&mut settings, "games", Some("#ff0000"));
        settings.save_snapshot();
        settings.set(&keys::SHOW_JOINS, true);
        rename(&mut settings, "games", "music", &[]);
        set(&mut settings, "news", Some("#00ff00"));
        settings.restore_snapshot();

        assert!(!settings.get(&keys::SHOW_JOINS));
        let saved = settings.get(&keys::TAB_GROUP_COLORS);
        let chosen = |name| tab_groups::chosen_color(&saved, name);
        assert_eq!(chosen("music").as_deref(), Some("#ff0000"));
        assert_eq!(chosen("news").as_deref(), Some("#00ff00"));
        assert_eq!(chosen("games"), None);
    }
}
