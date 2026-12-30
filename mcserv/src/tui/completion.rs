//! Suggestions for the command that is being typed in the console.
//!
//! They come from the usage texts of the server's own `help` command, so they include the commands
//! of plugins and mods. Texts such as `/time (add|query|set)` are split into parts, and the part at
//! the position of the cursor tells what can be typed there.

use std::collections::HashMap;

use crate::protocol::Usage;

/// The words that mark what a selector or a list of players can be used for.
const PLAYER_WORDS: [&str; 3] = ["player", "target", "name"];
/// The selectors that stand for one or more players or entities.
const SELECTORS: [&str; 5] = ["@a", "@p", "@r", "@s", "@e"];
/// The values of a game mode.
const GAMEMODES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];
/// The subcommands after which `execute` accepts the next subcommand.
const EXECUTE_PARTS: [&str; 14] = [
    "as", "at", "positioned", "rotated", "facing", "align", "anchored", "in", "summon", "on", "store", "if", "unless", "run",
];
/// The parts of old usage texts that look like fixed words but stand for a value.
const OLD_VALUES: [&str; 6] = ["address", "name", "dataValue", "state", "entity", "player"];

/// Something that can be typed at the cursor.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    /// The word to insert.
    pub word: String,
    /// What can follow the word.
    pub hint: String,
}

/// Everything known about what can be typed at the cursor.
#[derive(Default, Debug, PartialEq)]
pub struct Suggestions {
    /// The words that match the text so far.
    pub words: Vec<Suggestion>,
    /// The values that can be typed here but cannot be listed, such as `<message>`.
    pub values: Vec<String>,
    /// The command whose usage is missing. It has to be requested to get suggestions.
    pub missing: Option<String>,
}

/// The usages that the server reported, by command. The empty command stands for the list of all
/// commands.
pub type Usages = HashMap<String, Usage>;

/// One possibility for a word.
#[derive(Debug, PartialEq)]
enum Choice<'a> {
    /// This exact word.
    Word(&'a str),
    /// Any value, with its name.
    Value(&'a str),
}

/// Returns the word before the cursor that is being typed.
pub fn current_word(before_cursor: &str) -> &str {
    before_cursor.rsplit(' ').next().unwrap_or_default()
}

/// Returns what can be typed at the cursor, given the text before it and the names of players.
pub fn suggest(before_cursor: &str, usages: &Usages, players: &[String]) -> Suggestions {
    let missing = |command: &str| Suggestions { missing: Some(command.into()), ..Default::default() };
    let typed = before_cursor.trim_start();
    let typed = typed.strip_prefix('/').unwrap_or(typed);
    let word = current_word(typed);
    let Some(root) = usages.get("") else { return missing("") };
    let words: Vec<&str> = typed[..typed.len() - word.len()].split_whitespace().collect();

    if !words.is_empty() && !root.nested {
        return choices_of(old_parts(root, &words), word, players, true);
    }
    let command = resolve(&words, root);
    if is_finished(&command, usages) {
        return Suggestions::default();
    }
    let Some(usage) = usages.get(&command) else { return missing(&command) };
    let mut lines = &usage.lines;
    // After a finished subcommand, "execute" starts over with the next one
    if lines.is_empty() && command.starts_with("execute ") {
        match usages.get("execute") {
            Some(usage) => lines = &usage.lines,
            None => return missing("execute"),
        }
    }
    choices_of(lines.iter().map(|line| parts(line)).collect(), word, players, !root.nested)
}

/// Shortens a command to an equal one whose usage the server can describe.
///
/// The server does not follow other names such as `tp`, nor the command inside `execute`.
fn resolve(words: &[&str], root: &Usage) -> String {
    let Some((first, rest)) = words.split_first() else { return String::new() };
    if matches!(*first, "execute" | "return")
        && let Some(run) = rest.iter().position(|word| *word == "run")
    {
        return resolve(&rest[run + 1..], root);
    }
    let last_part = rest.iter().rposition(|word| EXECUTE_PARTS.contains(word)).unwrap_or(0);
    let rest = if *first == "execute" { &rest[last_part..] } else { rest };
    let name = root.lines.iter().find_map(|line| line.strip_prefix(first)?.strip_prefix(" -> "));
    [&[name.unwrap_or(first)], rest].concat().join(" ")
}

/// Returns whether nothing can follow a command, according to the usage of its shorter form.
///
/// This avoids a question to the server after every word of a chat message.
fn is_finished(command: &str, usages: &Usages) -> bool {
    let Some((shorter, last)) = command.rsplit_once(' ') else { return false };
    if is_finished(shorter, usages) {
        return true;
    }
    let Some(usage) = usages.get(shorter) else { return false };
    if usage.lines.is_empty() {
        return false;
    }
    let matching = |exact: bool| {
        let mut found = false;
        let mut finished = true;
        for line in &usage.lines {
            let parts = parts(line);
            let choices = parts.first().map(|part| choices(part, false)).unwrap_or_default();
            let fits = choices.iter().any(|choice| match choice {
                Choice::Word(word) => *word == last,
                Choice::Value(_) => !exact,
            });
            if fits {
                found = true;
                finished &= parts.len() == 1 && choices.len() == 1 && !line.contains(" -> ");
            }
        }
        found.then_some(finished)
    };
    matching(true).or_else(|| matching(false)).unwrap_or(true)
}

/// Returns the parts of an old command's usage from the position after `words`.
///
/// Old versions only describe whole commands, so each typed word counts as one part.
fn old_parts<'a>(root: &'a Usage, words: &[&str]) -> Vec<Vec<&'a str>> {
    root.lines
        .iter()
        .flat_map(|line| line.split(" OR /"))
        .map(parts)
        .filter(|parts| parts.first() == words.first() && parts.len() > words.len())
        .map(|mut parts| parts.split_off(words.len()))
        .collect()
}

/// Splits a usage text at the spaces outside of brackets.
fn parts(line: &str) -> Vec<&str> {
    let line = line.split(" -> ").next().unwrap_or_default();
    let mut depth = 0;
    let split = line.split(move |character| {
        match character {
            '(' | '[' | '<' => depth += 1,
            ')' | ']' | '>' => depth -= 1,
            _ => {}
        }
        character == ' ' && depth <= 0
    });
    split.filter(|part| !part.is_empty()).collect()
}

/// Returns the possibilities in one part of a usage text, such as `(add|<value>)`.
///
/// `old` versions also write values without angle brackets.
fn choices(part: &str, old: bool) -> Vec<Choice<'_>> {
    let inside = |open, close| part.strip_prefix(open).and_then(|part| part.strip_suffix(close));
    if let Some(group) = inside('(', ')').or_else(|| inside('[', ']')) {
        if old && !group.contains(['|', '<']) {
            return vec![Choice::Value(group)];
        }
        return group.split('|').flat_map(|part| choices(part, old)).collect();
    }
    match inside('<', '>') {
        Some(group) if group.contains('|') => group.split('|').flat_map(|part| choices(part, old)).collect(),
        Some(name) => vec![Choice::Value(name)],
        None if old && OLD_VALUES.contains(&part) => vec![Choice::Value(part)],
        None => vec![Choice::Word(part)],
    }
}

/// Collects the first part of every usage, limited to what matches the word so far.
fn choices_of(usages: Vec<Vec<&str>>, word: &str, players: &[String], old: bool) -> Suggestions {
    let mut found = Suggestions::default();
    let lower = word.to_lowercase();
    let mut add = |new: &str, hint: &str| {
        // Names such as "minecraft:time" only repeat the short ones
        let hidden = new.contains(':') && !word.contains(':');
        if new.to_lowercase().starts_with(&lower) && !hidden && !found.words.iter().any(|known| known.word == new) {
            found.words.push(Suggestion { word: new.into(), hint: hint.into() });
        }
    };
    let mut values = vec![];
    for parts in usages.iter().filter(|parts| !parts.is_empty()) {
        let hint = parts[1..].join(" ");
        for choice in choices(parts[0], old) {
            let name = match choice {
                Choice::Word(word) => {
                    add(word, &hint);
                    continue;
                }
                Choice::Value(name) => name,
            };
            if PLAYER_WORDS.iter().any(|word| name.contains(word)) {
                players.iter().for_each(|player| add(player, &hint));
                if name.contains("target") {
                    SELECTORS.iter().for_each(|selector| add(selector, &hint));
                }
            } else if matches!(name, "gamemode" | "mode") {
                GAMEMODES.iter().for_each(|mode| add(mode, &hint));
            }
            let value = format!("<{name}> {hint}").trim_end().to_string();
            if !values.contains(&value) {
                values.push(value);
            }
        }
    }
    found.values = values;
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usages(nested: bool, entries: &[(&str, &[&str])]) -> Usages {
        let usage = |lines: &[&str]| Usage { lines: lines.iter().map(|line| line.to_string()).collect(), nested };
        entries.iter().map(|(command, lines)| (command.to_string(), usage(lines))).collect()
    }

    fn words(typed: &str, usages: &Usages) -> Vec<String> {
        suggest(typed, usages, &["Notch".into()]).words.into_iter().map(|suggestion| suggestion.word).collect()
    }

    fn missing(typed: &str, usages: &Usages) -> Option<String> {
        suggest(typed, usages, &[]).missing
    }

    #[test]
    fn follows_the_usages_of_the_server() {
        let known = usages(true, &[
            ("", &["list [uuids]", "say <message>", "teleport (<location>|<destination>|<targets>)", "time (add|query|set)", "tp -> teleport", "minecraft:time (add|query|set)"]),
            ("time", &["add <time>", "query (day|daytime|gametime)", "set (day|noon|<time>)"]),
            ("time set", &["day", "noon", "<time>"]),
            ("time add", &["<time>"]),
            ("say", &["<message>"]),
        ]);
        assert_eq!(missing("t", &Usages::new()), Some(String::new()));
        assert_eq!(words("t", &known), ["teleport", "time", "tp"]);
        assert_eq!(words("/ti", &known), ["time"]);
        assert_eq!(missing("list ", &known).as_deref(), Some("list"));
        assert_eq!(words("minecraft:", &known), ["minecraft:time"]);
        assert_eq!(words("time ", &known), ["add", "query", "set"]);
        assert_eq!(suggest("time s", &known, &[]).words[0].hint, "(day|noon|<time>)");
        assert_eq!(words("time set n", &known), ["noon"]);
        assert_eq!(suggest("time set ", &known, &[]).values, ["<time>"]);
        assert_eq!(missing("time query ", &known).as_deref(), Some("time query"));
        assert_eq!(missing("tp Notch ", &known).as_deref(), Some("teleport Notch"));
        // Nothing follows these, so the server is not asked about them
        for finished in ["say hello ", "say hello to every one ", "time set day ", "time set 5 ", "time add 5 ", "time zzz "] {
            assert_eq!(suggest(finished, &known, &[]), Suggestions::default(), "{finished}");
        }
    }

    #[test]
    fn looks_inside_execute() {
        let known = usages(true, &[
            ("", &["execute (run|as|at)", "gamemode <gamemode> [<target>]"]),
            ("execute", &["run", "as <targets> -> execute", "at <targets> -> execute"]),
            ("execute as", &["<targets> -> execute"]),
            ("execute at", &["<targets> -> execute"]),
            ("execute as @a", &[]),
            ("execute at @s", &[]),
            ("gamemode creative", &["[<target>]"]),
        ]);
        assert_eq!(words("execute as N", &known), ["Notch"]);
        assert_eq!(words("execute as @a ", &known), ["run", "as", "at"]);
        assert_eq!(words("execute as @a at ", &known), ["Notch", "@a", "@p", "@r", "@s", "@e"]);
        assert_eq!(words("execute as @a at @s run ga", &known), ["gamemode"]);
        assert_eq!(words("execute as @a run gamemode creative N", &known), ["Notch"]);
    }

    #[test]
    fn reads_the_usages_of_old_versions() {
        let known = usages(false, &[(
            "",
            &[
                "ban-ip <address|name> [reason ...]",
                "gamemode <mode> [player]",
                "help",
                "time <set|add|query> <value>",
                "tp [target player] <destination player> OR /tp [target player] <x> <y> <z> [<yaw> <pitch>]",
            ],
        )]);
        assert_eq!(words("time ", &known), ["set", "add", "query"]);
        assert_eq!(suggest("time set ", &known, &[]).values, ["<value>"]);
        assert_eq!(words("gamemode c", &known), ["creative"]);
        assert_eq!(words("gamemode creative ", &known), ["Notch"]);
        assert_eq!(words("tp n", &known), ["Notch"]);
        assert_eq!(words("ban-ip a", &known), Vec::<String>::new());
        assert_eq!(suggest("help ", &known, &[]), Suggestions::default());
    }
}
