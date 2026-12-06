use review_buddy_core::{ai::Action, language::Language};
use std::cell::Cell;

thread_local! {
    // GPUI renders and dispatches input on its own thread. Tests can use
    // different locales without changing the app or test process environment.
    static LOCALE: Cell<Language> = const { Cell::new(Language::English) };
}

pub(super) fn set_language(language: Language) -> bool {
    LOCALE.with(|locale| locale.replace(language) != language)
}

pub(super) fn is_russian() -> bool {
    LOCALE.with(|locale| locale.get() == Language::Russian)
}

pub(super) fn t<'a>(en: &'a str, ru: &'a str) -> &'a str {
    if is_russian() {
        ru
    } else {
        en
    }
}

pub(super) fn plural<'a>(
    n: usize,
    en_one: &'a str,
    en_many: &'a str,
    ru_one: &'a str,
    ru_few: &'a str,
    ru_many: &'a str,
) -> &'a str {
    if !is_russian() {
        return if n == 1 { en_one } else { en_many };
    }
    if (11..=14).contains(&(n % 100)) {
        return ru_many;
    }
    match n % 10 {
        1 => ru_one,
        2..=4 => ru_few,
        _ => ru_many,
    }
}

pub(super) fn action(action: Action) -> &'static str {
    let ru = match action {
        Action::Discuss => "Обсудить",
        Action::Fix => "Исправить",
        Action::Summary => "Сводка",
        Action::PreReview => "Предварительная проверка",
        Action::DraftComment => "Черновик комментария",
    };
    t(action.label(), ru)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_text_and_russian_plural_forms() {
        let count = |n| plural(n, "file", "files", "файл", "файла", "файлов");
        assert_eq!(count(1), "file");
        assert_eq!(count(2), "files");
        set_language(Language::Russian);
        assert_eq!(count(1), "файл");
        assert_eq!(count(22), "файла");
        assert_eq!(count(111), "файлов");
        assert_eq!(action(Action::Fix), "Исправить");
        set_language(Language::English);
    }
}
