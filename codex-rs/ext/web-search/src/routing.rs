//! Splits a web.run call between a local command and OpenAI's search service,
//! and joins their answers into the one answer the service would give.
//!
//! The local command answers the commands it serves; the service answers the
//! rest. Page operations (open, click, find, screenshot) run where the page's
//! ref came from: a ref the service minted runs locally on the page its answer
//! named, and on the service only when its answer named none.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use codex_api::SearchCommands;
use codex_api::SearchResponse;
use codex_protocol::models::FunctionCallOutputContentItem;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value as JsonValue;

/// Names the commands the local command answers, comma-separated. Unset, it
/// answers the commands kagi-search-webrun serves.
pub(crate) const SERVES_ENV: &str = "CODEX_WEB_RUN_COMMAND_SERVES";

const COMMANDS: [&str; 11] = [
    "search_query",
    "literature_search_query",
    "image_query",
    "open",
    "click",
    "find",
    "screenshot",
    "finance",
    "weather",
    "sports",
    "time",
];
const DEFAULT_SERVED: [&str; 6] = [
    "search_query",
    "open",
    "click",
    "find",
    "screenshot",
    "time",
];

/// The service's answer to a call that produced no block.
pub(crate) const NO_TOOL_RESPONSE: &str =
    "Found no tool response. This likely means the arguments you provided were not valid.";
/// What the service puts after each block but the last.
const BLOCK_SEPARATOR: &str =
    "--------------------------------------------------------------------------------\n";
const CITE_OPEN: &str = "\u{e200}cite\u{e202}";
const CITE_SEPARATOR: char = '\u{e202}';
const CITE_END: char = '\u{e201}';

/// The local command and the commands it answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalBackend {
    pub(crate) command: OsString,
    pub(crate) served: ServedCommands,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServedCommands(BTreeSet<&'static str>);

impl ServedCommands {
    /// Reads a comma-separated list of command names; an unset or blank list
    /// stands for the default set.
    pub(crate) fn parse(list: Option<&str>) -> Self {
        let Some(list) = list.filter(|list| !list.trim().is_empty()) else {
            return Self(DEFAULT_SERVED.into_iter().collect());
        };
        let mut served = BTreeSet::new();
        for name in list
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            match COMMANDS.iter().find(|command| **command == name) {
                Some(command) => {
                    served.insert(*command);
                }
                None => tracing::warn!("{SERVES_ENV}: {name:?} is not a web.run command; ignored"),
            }
        }
        Self(served)
    }

    fn serves(&self, name: &str) -> bool {
        self.0.contains(name)
    }
}

/// The page a ref names, as the local command's `refs` request field carries it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct RefHint {
    pub(crate) url: String,
    pub(crate) title: String,
}

/// The refs the service minted in this thread, each with the page its answer
/// named, if it named one.
#[derive(Debug, Default)]
pub(crate) struct RemoteRefs {
    refs: Mutex<HashMap<String, Option<RefHint>>>,
    pub(crate) commit_lock: tokio::sync::Mutex<()>,
}

pub(crate) const REPLAY_KEY: &str = "web.search.v1";

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct RefDelta {
    local: Vec<String>,
    remote: BTreeMap<String, Option<RefHint>>,
}

impl RefDelta {
    pub(crate) fn from_answers(
        local: Option<&SearchResponse>,
        remote: Option<&SearchResponse>,
    ) -> Option<Self> {
        let local: Vec<_> = local
            .map(minted_refs)
            .unwrap_or_default()
            .into_keys()
            .collect();
        let remote = remote.map(minted_refs).unwrap_or_default();
        (!local.is_empty() || !remote.is_empty()).then_some(Self { local, remote })
    }
}

impl RemoteRefs {
    pub(crate) fn apply(&self, delta: RefDelta) {
        let mut refs = self.lock();
        // A local ref replaces an older mapping. The remote answer appears last.
        for ref_id in delta.local {
            refs.remove(&ref_id);
        }
        refs.extend(delta.remote);
    }

    #[cfg(test)]
    pub(crate) fn record_remote(&self, response: &SearchResponse) {
        if let Some(delta) = RefDelta::from_answers(None, Some(response)) {
            self.apply(delta);
        }
    }

    #[cfg(test)]
    pub(crate) fn record_local(&self, response: &SearchResponse) {
        if let Some(delta) = RefDelta::from_answers(Some(response), None) {
            self.apply(delta);
        }
    }

    fn origin(&self, ref_id: &str) -> Option<Option<RefHint>> {
        self.lock().get(ref_id).cloned()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Option<RefHint>>> {
        self.refs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The refs an answer cites or lists in its results, with the page each names.
fn minted_refs(response: &SearchResponse) -> BTreeMap<String, Option<RefHint>> {
    let mut refs: BTreeMap<String, Option<RefHint>> =
        cited_refs(&response.output).into_iter().collect();
    for result in response.results.iter().flatten() {
        let Some(ref_id) = result.get("ref_id").and_then(JsonValue::as_str) else {
            continue;
        };
        let text = |key: &str| result.get(key).and_then(JsonValue::as_str);
        let hint = text("url").map(|url| RefHint {
            url: url.to_string(),
            title: text("title").unwrap_or_default().to_string(),
        });
        let entry = refs.entry(ref_id.to_string()).or_default();
        if hint.is_some() {
            *entry = hint;
        }
    }
    refs
}

/// Returns the refs the text cites. A block opens with a `Title (url)` line
/// right before its citation, which gives the page of a ref cited alone.
fn cited_refs(text: &str) -> Vec<(String, Option<RefHint>)> {
    let mut refs = Vec::new();
    for (start, _) in text.match_indices(CITE_OPEN) {
        let cited = &text[start + CITE_OPEN.len()..];
        let Some(end) = cited.find(CITE_END) else {
            break;
        };
        let ids: Vec<&str> = cited[..end]
            .split(CITE_SEPARATOR)
            .filter(|ref_id| !ref_id.is_empty())
            .collect();
        let hint = match ids.as_slice() {
            [_] => text[..start].strip_suffix('\n').and_then(header_hint),
            _ => None,
        };
        refs.extend(
            ids.into_iter()
                .map(|ref_id| (ref_id.to_string(), hint.clone())),
        );
    }
    refs
}

fn header_hint(before: &str) -> Option<RefHint> {
    let line = before.rsplit('\n').next().unwrap_or(before);
    let (title, url) = line.strip_suffix(')')?.rsplit_once(" (")?;
    (url.contains("://") && !url.contains(char::is_whitespace)).then(|| RefHint {
        url: url.to_string(),
        title: title.to_string(),
    })
}

/// A call's commands, split between the local command and the service.
#[derive(Debug, PartialEq)]
pub(crate) struct Split {
    pub(crate) local: Option<SearchCommands>,
    pub(crate) remote: Option<SearchCommands>,
    /// The pages of the service's refs that the local part operates on.
    pub(crate) hints: BTreeMap<String, RefHint>,
}

/// Splits the commands by who answers them. A call without commands goes to
/// the local command, which answers it as the service does.
pub(crate) fn split(
    commands: SearchCommands,
    served: &ServedCommands,
    remote_refs: &RemoteRefs,
) -> Split {
    // No `..`: a command the service adds must be routed before this compiles.
    let SearchCommands {
        search_query,
        literature_search_query,
        image_query,
        open,
        click,
        find,
        screenshot,
        finance,
        weather,
        sports,
        time,
        response_length,
    } = commands;
    let mut local = SearchCommands {
        response_length,
        ..Default::default()
    };
    let mut remote = local.clone();
    let mut hints = BTreeMap::new();
    macro_rules! by_command {
        ($($command:ident),*) => {$(
            if let Some(entries) = $command {
                if served.serves(stringify!($command)) {
                    local.$command = Some(entries);
                } else {
                    remote.$command = Some(entries);
                }
            }
        )*};
    }
    macro_rules! by_ref {
        ($($command:ident),*) => {$(
            if let Some(operations) = $command {
                if served.serves(stringify!($command)) {
                    let (mut here, mut there) = (Vec::new(), Vec::new());
                    for operation in operations {
                        match remote_refs.origin(&operation.ref_id) {
                            Some(Some(hint)) => {
                                hints.insert(operation.ref_id.clone(), hint);
                                here.push(operation);
                            }
                            Some(None) => there.push(operation),
                            None => here.push(operation),
                        }
                    }
                    local.$command = (!here.is_empty() || there.is_empty()).then_some(here);
                    remote.$command = (!there.is_empty()).then_some(there);
                } else {
                    remote.$command = Some(operations);
                }
            }
        )*};
    }
    by_command!(
        search_query,
        literature_search_query,
        image_query,
        finance,
        weather,
        sports,
        time
    );
    by_ref!(open, click, find, screenshot);
    let local_used = list_lengths(&local).iter().any(Option::is_some);
    let remote_used = list_lengths(&remote).iter().any(Option::is_some);
    Split {
        local: (local_used || !remote_used).then_some(local),
        remote: remote_used.then_some(remote),
        hints,
    }
}

fn list_lengths(commands: &SearchCommands) -> [Option<usize>; 11] {
    [
        commands.search_query.as_ref().map(Vec::len),
        commands.literature_search_query.as_ref().map(Vec::len),
        commands.image_query.as_ref().map(Vec::len),
        commands.open.as_ref().map(Vec::len),
        commands.click.as_ref().map(Vec::len),
        commands.find.as_ref().map(Vec::len),
        commands.screenshot.as_ref().map(Vec::len),
        commands.finance.as_ref().map(Vec::len),
        commands.weather.as_ref().map(Vec::len),
        commands.sports.as_ref().map(Vec::len),
        commands.time.as_ref().map(Vec::len),
    ]
}

fn operations(commands: &SearchCommands) -> u64 {
    let count: usize = list_lengths(commands).iter().flatten().sum();
    u64::try_from(count).unwrap_or(u64::MAX).max(1)
}

/// The part of the call's output budget that one part gets: a share by its
/// count of operations, so that the joined answer stays within the budget.
pub(crate) fn budget_share(
    total: Option<u64>,
    part: &SearchCommands,
    other: Option<&SearchCommands>,
) -> Option<u64> {
    let total = total?;
    let Some(other) = other else {
        return Some(total);
    };
    let (mine, theirs) = (u128::from(operations(part)), u128::from(operations(other)));
    let share = u128::from(total) * mine / (mine + theirs);
    Some(u64::try_from(share).unwrap_or(total).max(1))
}

/// One part's answer: the service's response and, from a local command, the
/// content items that carry its images.
#[derive(Debug, PartialEq)]
pub(crate) struct Answer {
    pub(crate) response: SearchResponse,
    pub(crate) content: Option<Vec<FunctionCallOutputContentItem>>,
}

/// Joins the parts' answers as one answer of the service: the local blocks
/// first, then the service's. A part without a block is left out beside one
/// with blocks. A failed part fails the call, as one failed service call does.
pub(crate) fn merge(
    local: Option<Result<Answer, String>>,
    remote: Option<Result<Answer, String>>,
) -> Result<Answer, String> {
    let local = local.transpose()?;
    let remote = remote.transpose()?;
    match (local, remote) {
        (Some(local), Some(remote)) => Ok(join(local, remote)),
        (Some(answer), None) | (None, Some(answer)) => Ok(answer),
        (None, None) => Err("web.run has no search backend".to_string()),
    }
}

fn join(local: Answer, remote: Answer) -> Answer {
    let results = match (local.response.results, remote.response.results) {
        (None, None) => None,
        (local, remote) => Some(local.into_iter().chain(remote).flatten().collect()),
    };
    if remote.response.output == NO_TOOL_RESPONSE {
        return Answer {
            response: SearchResponse {
                results,
                ..local.response
            },
            content: local.content,
        };
    }
    if local.response.output == NO_TOOL_RESPONSE {
        return Answer {
            response: SearchResponse {
                results,
                ..remote.response
            },
            content: remote.content,
        };
    }
    let remote_text = format!("{BLOCK_SEPARATOR}{}", remote.response.output);
    let content = local.content.map(|mut items| {
        items.push(FunctionCallOutputContentItem::InputText {
            text: remote_text.clone(),
        });
        items
    });
    Answer {
        response: SearchResponse {
            encrypted_output: None,
            output: format!("{}{remote_text}", local.response.output),
            results,
        },
        content,
    }
}

#[cfg(test)]
#[path = "routing_split_tests.rs"]
mod tests;
