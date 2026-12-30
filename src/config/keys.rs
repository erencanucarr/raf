use gtk::gdk;

pub struct KeyAction {
    pub name: &'static str,
    pub action: &'static str,
    pub default: &'static [&'static str],
    pub summary: &'static str,
}

const fn key(
    name: &'static str,
    action: &'static str,
    default: &'static [&'static str],
    summary: &'static str,
) -> KeyAction {
    KeyAction {
        name,
        action,
        default,
        summary,
    }
}

pub const ACTIONS: &[KeyAction] = &[
    key(
        "new_window",
        "app.new-window",
        &["<Control>n"],
        "Open a new window.",
    ),
    key(
        "close_window",
        "win.close-window",
        &["<Control>q"],
        "Close the window.",
    ),
    key("new_tab", "win.new-tab", &["<Control>t"], "Open a new tab."),
    key(
        "close_tab",
        "win.close-tab",
        &["<Control>w"],
        "Close the tab.",
    ),
    key(
        "next_tab",
        "win.next-tab",
        &["<Control>Tab", "<Control>Page_Down"],
        "Switch to the next tab.",
    ),
    key(
        "previous_tab",
        "win.previous-tab",
        &["<Control><Shift>Tab", "<Control>Page_Up"],
        "Switch to the previous tab.",
    ),
    key("back", "win.go-back", &["<Alt>Left"], "Go back."),
    key("forward", "win.go-forward", &["<Alt>Right"], "Go forward."),
    key("up", "win.go-up", &["<Alt>Up"], "Go to the parent folder."),
    key(
        "home",
        "win.go-home",
        &["<Alt>Home"],
        "Go to the home folder.",
    ),
    key(
        "undo",
        "win.undo",
        &["<Control>z"],
        "Undo the last copy, move, link, rename or trash.",
    ),
    key(
        "history",
        "win.history",
        &["<Control><Alt>z"],
        "Show the history of file operations, where any of them can be undone.",
    ),
    key(
        "copy",
        "win.copy",
        &["<Control>c"],
        "Copy the selected items.",
    ),
    key("cut", "win.cut", &["<Control>x"], "Cut the selected items."),
    key(
        "paste",
        "win.paste",
        &["<Control>v"],
        "Paste the copied or cut items here.",
    ),
    key(
        "rename",
        "win.rename",
        &["F2"],
        "Rename the selected items, one or many at once.",
    ),
    key(
        "new_folder",
        "win.new-folder",
        &["<Control><Shift>n"],
        "Make a new folder here and name it.",
    ),
    key(
        "new_file",
        "win.new-file",
        &[],
        "Make a new empty file here and name it.",
    ),
    key(
        "trash",
        "win.trash",
        &["Delete"],
        "Move the selected items to the trash.",
    ),
    key(
        "delete",
        "win.delete",
        &["<Shift>Delete"],
        "Delete the selected items for good, after asking.",
    ),
    key(
        "reload",
        "win.reload",
        &["F5", "<Control>r"],
        "Reload the folder.",
    ),
    key(
        "edit_location",
        "win.focus-location",
        &["<Control>l"],
        "Edit the location.",
    ),
    key(
        "toggle_hidden",
        "win.toggle-hidden",
        &["<Control>h"],
        "Show or hide hidden files.",
    ),
    key(
        "search",
        "win.search",
        &["<Control>f"],
        "Search for a name in this folder and every folder below it; Escape goes back to the folder.",
    ),
    key(
        "preferences",
        "app.preferences",
        &["<Control>comma"],
        "Open the preferences window.",
    ),
    key(
        "toggle_sidebar",
        "win.toggle-sidebar",
        &["F9"],
        "Show or hide the sidebar.",
    ),
    key(
        "split_view",
        "win.toggle-split",
        &["F3"],
        "Split the tab into two panes, or close the pane you are not in.",
    ),
    key(
        "open_terminal",
        "win.open-terminal",
        &["F4"],
        "Open a terminal in the folder.",
    ),
    key(
        "preview",
        "win.preview",
        &["space"],
        "Preview the selected item; Space or Escape closes the preview.",
    ),
    key(
        "list_view",
        "win.view-list",
        &["<Control>1"],
        "Switch to the list view.",
    ),
    key(
        "grid_view",
        "win.view-grid",
        &["<Control>2"],
        "Switch to the grid view.",
    ),
    key(
        "tab_1",
        "win.select-tab(0)",
        &["<Alt>1"],
        "Switch to tab 1.",
    ),
    key(
        "tab_2",
        "win.select-tab(1)",
        &["<Alt>2"],
        "Switch to tab 2.",
    ),
    key(
        "tab_3",
        "win.select-tab(2)",
        &["<Alt>3"],
        "Switch to tab 3.",
    ),
    key(
        "tab_4",
        "win.select-tab(3)",
        &["<Alt>4"],
        "Switch to tab 4.",
    ),
    key(
        "tab_5",
        "win.select-tab(4)",
        &["<Alt>5"],
        "Switch to tab 5.",
    ),
    key(
        "tab_6",
        "win.select-tab(5)",
        &["<Alt>6"],
        "Switch to tab 6.",
    ),
    key(
        "tab_7",
        "win.select-tab(6)",
        &["<Alt>7"],
        "Switch to tab 7.",
    ),
    key(
        "tab_8",
        "win.select-tab(7)",
        &["<Alt>8"],
        "Switch to tab 8.",
    ),
    key(
        "tab_9",
        "win.select-tab(8)",
        &["<Alt>9"],
        "Switch to tab 9.",
    ),
];

const MODIFIERS: [(&str, &[&str]); 5] = [
    ("Control", &["control", "ctrl", "primary"]),
    ("Shift", &["shift"]),
    ("Alt", &["alt", "mod1"]),
    ("Super", &["super", "mod4"]),
    ("Meta", &["meta"]),
];

fn is_function_key(name: &str) -> bool {
    name.strip_prefix('F')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn key_name(text: &str) -> Option<String> {
    let name = if text.len() == 1 {
        text.to_ascii_lowercase()
    } else {
        text.to_string()
    };
    gdk::Key::from_name(name.as_str()).map(|_| name)
}

pub fn parse_accelerator(text: &str) -> Result<String, String> {
    let mut rest = text.trim();
    let mut held = [false; MODIFIERS.len()];
    while let Some(after_bracket) = rest.strip_prefix('<') {
        let Some((modifier, after_modifier)) = after_bracket.split_once('>') else {
            return Err(format!("\"{text}\" has an unclosed \"<\""));
        };
        let wanted = modifier.to_ascii_lowercase();
        let Some(position) = MODIFIERS
            .iter()
            .position(|(_, spellings)| spellings.contains(&wanted.as_str()))
        else {
            return Err(format!(
                "\"<{modifier}>\" is not a modifier; use <Control>, <Shift>, <Alt> or <Super>"
            ));
        };
        held[position] = true;
        rest = after_modifier;
    }
    if rest.is_empty() {
        return Err(format!("\"{text}\" names no key"));
    }
    let Some(name) = key_name(rest) else {
        return Err(format!("\"{rest}\" is not a key name"));
    };
    let holds_command_modifier = held[0] || held[2] || held[3];
    if !holds_command_modifier && !is_function_key(&name) && name != "Delete" && name != "space" {
        return Err(format!(
            "\"{text}\" needs <Control>, <Alt> or <Super>; without one only function keys, Delete and Space can be bound"
        ));
    }
    let modifiers: String = MODIFIERS
        .iter()
        .zip(held)
        .filter(|(_, is_held)| *is_held)
        .map(|((name, _), _)| format!("<{name}>"))
        .collect();
    Ok(format!("{modifiers}{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accelerators_are_normalised() {
        assert_eq!(parse_accelerator("<Control>t").unwrap(), "<Control>t");
        assert_eq!(parse_accelerator("<ctrl>T").unwrap(), "<Control>t");
        assert_eq!(
            parse_accelerator("<Shift><Primary>Tab").unwrap(),
            "<Control><Shift>Tab"
        );
        assert_eq!(parse_accelerator(" <Alt>Left ").unwrap(), "<Alt>Left");
        assert_eq!(parse_accelerator("<Super>e").unwrap(), "<Super>e");
        assert_eq!(parse_accelerator("F5").unwrap(), "F5");
        assert_eq!(parse_accelerator("<Shift>F10").unwrap(), "<Shift>F10");
        assert_eq!(parse_accelerator("space").unwrap(), "space");
        assert_eq!(parse_accelerator(" space ").unwrap(), "space");
        assert_eq!(parse_accelerator("<Shift>space").unwrap(), "<Shift>space");
        assert_eq!(
            parse_accelerator("<Control>space").unwrap(),
            "<Control>space"
        );
    }

    #[test]
    fn unknown_modifiers_and_keys_are_rejected() {
        assert!(
            parse_accelerator("<Hyper>t")
                .unwrap_err()
                .contains("modifier")
        );
        assert!(
            parse_accelerator("<Control>NoSuchKey")
                .unwrap_err()
                .contains("key name")
        );
        assert!(
            parse_accelerator("<Control")
                .unwrap_err()
                .contains("unclosed")
        );
        assert!(
            parse_accelerator("<Control>")
                .unwrap_err()
                .contains("names no key")
        );
        assert!(parse_accelerator("").unwrap_err().contains("names no key"));
    }

    #[test]
    fn typing_keys_need_a_command_modifier() {
        for accelerator in ["a", "<Shift>a", "BackSpace", "Return", "Down", "Tab"] {
            assert!(parse_accelerator(accelerator).is_err(), "{accelerator}");
        }
    }

    #[test]
    fn default_bindings_are_valid_and_canonical() {
        for action in ACTIONS {
            for accelerator in action.default {
                assert_eq!(parse_accelerator(accelerator).as_deref(), Ok(*accelerator));
            }
        }
    }

    #[test]
    fn action_names_are_unique() {
        let mut names: Vec<_> = ACTIONS.iter().map(|action| action.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), ACTIONS.len());
    }
}
