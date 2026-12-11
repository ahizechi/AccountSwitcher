//! Saved accounts: the one place that changes them, their Credential Manager target names, and
//! input validation.

use crate::creds::{Secret, Store};
use crate::{prefs, rank};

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
fn ordered<T>(mut items: Vec<T>, order: &str, name: impl Fn(&T) -> &str) -> Vec<T> {
    let saved: Vec<String> = order.lines().map(str::to_lowercase).collect();
    items.sort_by_key(|i| {
        let n = name(i).to_lowercase();
        saved.iter().position(|s| *s == n).unwrap_or(usize::MAX)
    });
    items
}

/// The saved form of an arrangement: one nickname per line (nicknames can't contain line breaks).
fn order_text<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names.into_iter().collect::<Vec<_>>().join("\n")
}

/// `order` without `name`, so an account added later under that name goes at the end.
fn removed_from_order(order: &str, name: &str) -> String {
    order_text(order.lines().filter(|l| !same(l, name)))
}

/// `order` with `old` renamed to `new`, so a renamed account keeps its place.
fn renamed_in_order(order: &str, old: &str, new: &str) -> String {
    order_text(order.lines().map(|l| if same(l, old) { new } else { l }))
}

// ---- Saved accounts ---------------------------------------------------------------------------
//
// A saved account lives in four places: its credential (nickname, username, password), its place
// in `AccountOrder`, `LastAccount` when it was the last one signed in to, and its player id and
// rank under `Ranks`. Only these functions change them, so the four stay in step, and they all
// match nicknames the one way Credential Manager does: ignoring case.

/// Whether two nicknames name the same account.
pub fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// A saved account with what is kept about it.
pub struct Saved {
    pub nickname: String,
    pub username: String,
    /// Its player id, and its rank once one was read.
    pub record: Option<rank::Record>,
}

/// Every saved account, in the player's order, and the nickname of the one last signed in to.
pub fn list(store: &Store) -> (Vec<Saved>, Option<String>) {
    let saved: Vec<Saved> = store
        .list()
        .into_iter()
        .map(|a| Saved { record: rank::load(&a.nickname), nickname: a.nickname, username: a.username })
        .collect();
    let order = prefs::get_string(prefs::ACCOUNT_ORDER).unwrap_or_default();
    let saved = ordered(saved, &order, |a| &a.nickname);
    let last = prefs::get_string(prefs::LAST_ACCOUNT)
        .and_then(|l| saved.iter().find(|a| same(&a.nickname, &l)).map(|a| a.nickname.clone()));
    (saved, last)
}

/// Saves a new account. Nothing is known about it yet.
pub fn add(store: &Store, nickname: &str, username: &str, password: &Secret) -> Result<(), String> {
    store.save(nickname, username, password)?;
    rank::forget(nickname);
    Ok(())
}

/// Changes an account: `old` becomes `nickname`, keeping its place and its last-used mark.
/// `password` None keeps the saved one. Its player id and rank go with it, unless it now signs in
/// to another Riot account.
pub fn edit(store: &Store, old: &str, nickname: &str, username: &str, password: Option<&Secret>) -> Result<(), String> {
    let was = store.username(old);
    store.update(old, nickname, username, password)?;
    if prefs::get_string(prefs::LAST_ACCOUNT).is_some_and(|l| same(&l, old)) {
        prefs::set_string(prefs::LAST_ACCOUNT, nickname);
    }
    if let Some(order) = prefs::get_string(prefs::ACCOUNT_ORDER) {
        prefs::set_string(prefs::ACCOUNT_ORDER, &renamed_in_order(&order, old, nickname));
    }
    if was.is_some_and(|w| w.eq_ignore_ascii_case(username)) {
        rank::rename(old, nickname);
    } else {
        rank::forget(old);
        rank::forget(nickname);
    }
    Ok(())
}

/// Removes an account and everything kept about it.
pub fn remove(store: &Store, nickname: &str) -> Result<(), String> {
    store.delete(nickname)?;
    if prefs::get_string(prefs::LAST_ACCOUNT).is_some_and(|l| same(&l, nickname)) {
        prefs::set_string(prefs::LAST_ACCOUNT, "");
    }
    if let Some(order) = prefs::get_string(prefs::ACCOUNT_ORDER) {
        prefs::set_string(prefs::ACCOUNT_ORDER, &removed_from_order(&order, nickname));
    }
    rank::forget(nickname);
    Ok(())
}

/// Keeps the order the player arranged the accounts in.
pub fn reorder<'a>(nicknames: impl IntoIterator<Item = &'a str>) {
    prefs::set_string(prefs::ACCOUNT_ORDER, &order_text(nicknames));
}

/// Marks `nickname` as the account last signed in to.
pub fn set_last(nickname: &str) {
    prefs::set_string(prefs::LAST_ACCOUNT, nickname);
}

/// Keeps what a rank read found. The signed-in player's id goes to `bind` (the account just
/// switched to, if the read still belongs to that switch) unless the client names a different
/// login, taking it from any account that had it. When the client names no login, someone else
/// signing in by hand during the switch is taken for `bind`; the next switch to either account
/// puts that right. Every rank read is kept with the account whose id it is.
pub fn keep_ranks(store: &Store, reading: &rank::Reading, bind: Option<&str>) {
    let saved: Vec<String> = store.list().into_iter().map(|a| a.nickname).collect();
    let owner = |puuid: &str| saved.iter().find(|n| rank::load(n).is_some_and(|r| r.puuid == puuid)).cloned();
    let me = &reading.signed_in;
    let bind = bind.filter(|_| reading.matches_username).and_then(|b| saved.iter().find(|n| same(n, b)));
    if let Some(nickname) = bind.filter(|n| rank::load(n).is_none_or(|r| r.puuid != me.puuid)) {
        let previous = owner(&me.puuid);
        let rank = previous.as_deref().and_then(rank::load).and_then(|r| r.rank);
        if let Some(previous) = previous {
            rank::forget(&previous);
        }
        rank::save(nickname, &rank::Record { puuid: me.puuid.clone(), shard: me.shard.clone(), rank });
    }
    for found in std::iter::once(me).chain(&reading.others) {
        let Some(nickname) = owner(&found.puuid) else { continue };
        let Some(mut record) = rank::load(&nickname) else { continue };
        if found.puuid == me.puuid {
            record.shard = me.shard.clone();
        }
        if found.rank.is_some() {
            record.rank = found.rank;
        }
        rank::save(&nickname, &record);
    }
}
