//! Account nicknames, their Credential Manager target names, and input validation.

pub const MAX_NICKNAME: usize = 40;
/// Credential Manager allows 513 characters; Riot usernames are far shorter.
pub const MAX_USERNAME: usize = 256;
/// Credential Manager allows 2,560 bytes of secret (1,280 UTF-16 units).
pub const MAX_PASSWORD: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalid {
    NicknameEmpty,
    NicknameTooLong,
    NicknameTaken,
    UsernameEmpty,
    UsernameTooLong,
    PasswordEmpty,
    PasswordTooLong,
    ControlCharacter,
}

impl Invalid {
    pub fn message(self) -> &'static str {
        match self {
            Invalid::NicknameEmpty => "Enter a nickname for this account.",
            Invalid::NicknameTooLong => "Keep the nickname to 40 characters or fewer.",
            Invalid::NicknameTaken => "Another saved account already uses this nickname.",
            Invalid::UsernameEmpty => "Enter the Riot username.",
            Invalid::UsernameTooLong => "That username is too long.",
            Invalid::PasswordEmpty => "Enter the password.",
            Invalid::PasswordTooLong => "That password is too long.",
            Invalid::ControlCharacter => "Nicknames and usernames can't contain tabs or line breaks.",
        }
    }
}

pub fn target_for(prefix: &str, nickname: &str) -> String {
    format!("{prefix}{nickname}")
}

/// The nickname in a target name, or None for a credential that is not ours.
pub fn nickname_from_target<'a>(prefix: &str, target: &'a str) -> Option<&'a str> {
    target.strip_prefix(prefix).filter(|n| !n.is_empty())
}

/// Checks the add/edit form. Nickname and username are compared after trimming (the caller
/// stores the trimmed values); the password is never trimmed. `password_len` is None when
/// editing and the password field was left blank (keep the saved one). `editing` is the
/// nickname being edited, which may keep its own name.
pub fn validate(
    nickname: &str,
    username: &str,
    password_len: Option<usize>,
    existing: &[String],
    editing: Option<&str>,
) -> Result<(), Invalid> {
    let nickname = nickname.trim();
    let username = username.trim();
    if nickname.is_empty() {
        return Err(Invalid::NicknameEmpty);
    }
    if nickname.chars().count() > MAX_NICKNAME {
        return Err(Invalid::NicknameTooLong);
    }
    if nickname.chars().chain(username.chars()).any(char::is_control) {
        return Err(Invalid::ControlCharacter);
    }
    // Two nicknames that differ only in case would look like the same account in the panel.
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let renamed_onto_other = existing.iter().any(|e| same(e, nickname) && !editing.is_some_and(|ed| same(ed, e)));
    if renamed_onto_other {
        return Err(Invalid::NicknameTaken);
    }
    if username.is_empty() {
        return Err(Invalid::UsernameEmpty);
    }
    if username.chars().count() > MAX_USERNAME {
        return Err(Invalid::UsernameTooLong);
    }
    match password_len {
        Some(0) => Err(Invalid::PasswordEmpty),
        Some(n) if n > MAX_PASSWORD => Err(Invalid::PasswordTooLong),
        None if editing.is_none() => Err(Invalid::PasswordEmpty),
        _ => Ok(()),
    }
}

/// Puts `items` in the order the player arranged them: `order` holds one nickname per line (case
/// ignored). Accounts it doesn't name, such as ones added since, follow in the order given.
pub fn ordered<T>(mut items: Vec<T>, order: &str, name: impl Fn(&T) -> &str) -> Vec<T> {
    let saved: Vec<String> = order.lines().map(str::to_lowercase).collect();
    items.sort_by_cached_key(|i| {
        let n = name(i).to_lowercase();
        saved.iter().position(|s| *s == n).unwrap_or(usize::MAX)
    });
    items
}

/// The saved form of an arrangement: one nickname per line (nicknames can't contain line breaks).
pub fn order_text<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names.into_iter().collect::<Vec<_>>().join("\n")
}

/// `order` without `name`, so an account added later under that name goes at the end.
pub fn removed_from_order(order: &str, name: &str) -> String {
    let name = name.to_lowercase();
    order_text(order.lines().filter(|l| l.to_lowercase() != name))
}

/// `order` with `old` renamed to `new`, so a renamed account keeps its place.
pub fn renamed_in_order(order: &str, old: &str, new: &str) -> String {
    let old = old.to_lowercase();
    order_text(order.lines().map(|l| if l.to_lowercase() == old { new } else { l }))
}
