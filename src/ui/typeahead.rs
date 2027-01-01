#[derive(Clone, Copy)]
pub enum Step {
    Next,
    Previous,
}

fn loose(character: char) -> Option<char> {
    match character {
        '\u{307}' => None,
        'ı' | 'İ' | 'I' => Some('i'),
        other => other.to_lowercase().next(),
    }
}

pub fn loosened(text: &str) -> String {
    text.chars().filter_map(loose).collect()
}

pub fn contains_loosely(name: &str, wanted: &str) -> bool {
    wanted.is_empty() || loosened(name).contains(wanted)
}

pub fn starts_loosely(key: &str, typed: &str) -> bool {
    let mut key = key.chars().filter_map(loose);
    typed
        .chars()
        .filter_map(loose)
        .all(|wanted| key.next() == Some(wanted))
}

fn repeats_one_character(typed: &str) -> Option<char> {
    let mut characters = typed.chars();
    let first = characters.next()?;
    let mut count = 1;
    for character in characters {
        if loose(character) != loose(first) {
            return None;
        }
        count += 1;
    }
    (count > 1).then_some(first)
}

pub fn next_match(
    count: usize,
    key_at: impl Fn(usize) -> Option<String>,
    typed: &str,
    current: Option<usize>,
) -> Option<usize> {
    if count == 0 || typed.is_empty() {
        return None;
    }
    let find = |prefix: &str, skip_current: bool| {
        let start = match current {
            Some(index) if skip_current => index + 1,
            Some(index) => index,
            None => 0,
        };
        (0..count)
            .map(|step| (start + step) % count)
            .find(|index| key_at(*index).is_some_and(|key| starts_loosely(&key, prefix)))
    };
    if let Some(repeated) = repeats_one_character(typed)
        && find(typed, false).is_none()
    {
        return find(&repeated.to_string(), true);
    }
    find(typed, false)
}

pub fn step(count: usize, current: Option<usize>, step: Step) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match (current, step) {
        (None, _) => 0,
        (Some(index), Step::Next) if index >= last => 0,
        (Some(index), Step::Next) => index + 1,
        (Some(0), Step::Previous) => last,
        (Some(index), Step::Previous) => index - 1,
    })
}

/// The match before or after the current one, round the ends of the list.
pub fn step_match(
    count: usize,
    key_at: impl Fn(usize) -> Option<String>,
    typed: &str,
    current: Option<usize>,
    step: Step,
) -> Option<usize> {
    let Some(current) = current.filter(|_| count > 0 && !typed.is_empty()) else {
        return next_match(count, key_at, typed, None);
    };
    let find = |prefix: &str| {
        (1..=count)
            .map(|distance| match step {
                Step::Next => (current + distance) % count,
                Step::Previous => (current + count - distance) % count,
            })
            .find(|index| key_at(*index).is_some_and(|key| starts_loosely(&key, prefix)))
    };
    find(typed).or_else(|| find(&repeats_one_character(typed)?.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(names: &[&str], typed: &str, current: Option<usize>) -> Option<usize> {
        next_match(
            names.len(),
            |index| names.get(index).map(|name| name.to_lowercase()),
            typed,
            current,
        )
    }

    #[test]
    fn a_word_finds_its_file_from_anywhere() {
        let names = ["ali.txt", "ahmet.txt", "ayşe.png", "zeki"];
        assert_eq!(pick(&names, "ahmet", Some(3)), Some(1));
        assert_eq!(pick(&names, "ah", Some(1)), Some(1));
        assert_eq!(pick(&names, "q", Some(0)), None);
    }

    #[test]
    fn the_same_letter_steps_through_its_matches() {
        let names = ["ali", "ahmet", "ayşe", "zeki"];
        assert_eq!(pick(&names, "a", None), Some(0));
        assert_eq!(pick(&names, "aa", Some(0)), Some(1));
        assert_eq!(pick(&names, "aa", Some(1)), Some(2));
        assert_eq!(pick(&names, "aaa", Some(2)), Some(0));
        assert_eq!(pick(&names, "z", Some(3)), Some(3));
    }

    #[test]
    fn deleting_back_to_one_letter_keeps_the_match() {
        let names = ["MEGA", "Music", "Mutter"];
        assert_eq!(pick(&names, "m", Some(1)), Some(1));
    }

    #[test]
    fn a_word_of_one_repeated_letter_prefers_a_real_match() {
        let names = ["aa.txt", "ab"];
        assert_eq!(pick(&names, "aa", Some(1)), Some(0));
    }

    #[test]
    fn turkish_dotted_and_dotless_i_match_each_other() {
        assert!(starts_loosely(&"Işık".to_lowercase(), "ışı"));
        assert!(starts_loosely(&"İzmir".to_lowercase(), "izm"));
        assert!(starts_loosely("istanbul", "İst"));
        assert!(!starts_loosely("ahmet", "ahmed"));
    }

    #[test]
    fn stepping_visits_every_match_in_both_directions() {
        let names = ["MEGA", "go", "Music", "Videos", "music.txt"];
        let step = |typed: &str, current, step| {
            step_match(
                names.len(),
                |index| names.get(index).map(|name| name.to_lowercase()),
                typed,
                current,
                step,
            )
        };
        assert_eq!(step("mu", Some(2), Step::Next), Some(4));
        assert_eq!(step("mu", Some(4), Step::Next), Some(2));
        assert_eq!(step("m", Some(0), Step::Next), Some(2));
        assert_eq!(step("m", Some(0), Step::Previous), Some(4));
        assert_eq!(step("mm", Some(0), Step::Next), Some(2));
        assert_eq!(step("go", Some(1), Step::Next), Some(1));
        assert_eq!(step("x", Some(1), Step::Next), None);
        assert_eq!(step("", Some(1), Step::Next), None);
        assert_eq!(step("mu", None, Step::Next), Some(2));
    }

    #[test]
    fn stepping_through_a_filtered_list_goes_round_its_ends() {
        assert_eq!(step(3, None, Step::Next), Some(0));
        assert_eq!(step(3, Some(0), Step::Next), Some(1));
        assert_eq!(step(3, Some(2), Step::Next), Some(0));
        assert_eq!(step(3, Some(0), Step::Previous), Some(2));
        assert_eq!(step(0, None, Step::Next), None);
    }

    #[test]
    fn filtering_matches_anywhere_in_the_name_and_ignores_case() {
        assert!(contains_loosely("Holiday 2024.png", &loosened("2024")));
        assert!(contains_loosely("Holiday 2024.png", &loosened("PNG")));
        assert!(contains_loosely("ISTANBUL.jpg", &loosened("istanbul")));
        assert!(!contains_loosely("notes.txt", &loosened("png")));
        assert!(contains_loosely("anything", ""));
    }
}
