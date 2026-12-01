use codex_api::OpenOperation;
use codex_api::SearchCommands;
use codex_api::SearchQuery;
use codex_api::SearchResponse;
use codex_api::SearchResponseLength;
use codex_api::TimeOperation;
use codex_api::WeatherOperation;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::ImageReference;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::Answer;
use super::BLOCK_SEPARATOR;
use super::DEFAULT_SERVED;
use super::NO_TOOL_RESPONSE;
use super::RefHint;
use super::RemoteRefs;
use super::ServedCommands;
use super::Split;
use super::budget_share;
use super::cited_refs;
use super::merge;
use super::minted_refs;
use super::split;

fn query(q: &str) -> Vec<SearchQuery> {
    vec![SearchQuery {
        q: q.to_string(),
        recency: None,
        domains: None,
    }]
}

fn open(ref_ids: &[&str]) -> Vec<OpenOperation> {
    ref_ids
        .iter()
        .map(|ref_id| OpenOperation {
            ref_id: ref_id.to_string(),
            lineno: None,
        })
        .collect()
}

fn cite(ref_id: &str) -> String {
    format!("\u{e200}cite\u{e202}{ref_id}\u{e201}")
}

fn response(output: &str) -> SearchResponse {
    SearchResponse {
        encrypted_output: None,
        output: output.to_string(),
        results: None,
    }
}

fn answer(output: &str, results: Option<Vec<serde_json::Value>>) -> Answer {
    Answer {
        response: SearchResponse {
            results,
            ..response(output)
        },
        content: None,
    }
}

fn hint(url: &str, title: &str) -> RefHint {
    RefHint {
        url: url.to_string(),
        title: title.to_string(),
    }
}

#[test]
fn the_separator_is_the_services_80_dashes() {
    assert_eq!(BLOCK_SEPARATOR, format!("{}\n", "-".repeat(80)));
}

#[test]
fn served_commands_default_to_what_kagi_search_webrun_serves() {
    let default = ServedCommands(DEFAULT_SERVED.into_iter().collect());
    assert_eq!(ServedCommands::parse(None), default);
    assert_eq!(ServedCommands::parse(Some(" ")), default);

    let served = ServedCommands::parse(Some("image_query, time,,not_a_command"));
    assert_eq!(
        served,
        ServedCommands(["image_query", "time"].into_iter().collect())
    );
}

#[test]
fn commands_go_to_whoever_serves_them_and_both_keep_the_length() {
    let commands = SearchCommands {
        search_query: Some(query("rust")),
        image_query: Some(query("ferris")),
        weather: Some(vec![WeatherOperation {
            location: "France, Ile-de-France, Paris".to_string(),
            start: None,
            duration: None,
        }]),
        time: Some(vec![TimeOperation {
            utc_offset: "+00:00".to_string(),
        }]),
        response_length: Some(SearchResponseLength::Short),
        ..Default::default()
    };
    let Split {
        local,
        remote,
        hints,
    } = split(
        commands.clone(),
        &ServedCommands::parse(None),
        &RemoteRefs::default(),
    );
    assert_eq!(
        local,
        Some(SearchCommands {
            search_query: commands.search_query.clone(),
            time: commands.time.clone(),
            response_length: Some(SearchResponseLength::Short),
            ..Default::default()
        })
    );
    assert_eq!(
        remote,
        Some(SearchCommands {
            image_query: commands.image_query.clone(),
            weather: commands.weather,
            response_length: Some(SearchResponseLength::Short),
            ..Default::default()
        })
    );
    assert!(hints.is_empty());
}

#[test]
fn a_call_with_only_local_or_no_commands_never_reaches_the_service() {
    let served = ServedCommands::parse(None);
    for commands in [
        SearchCommands::default(),
        SearchCommands {
            response_length: Some(SearchResponseLength::Long),
            ..Default::default()
        },
        SearchCommands {
            search_query: Some(query("rust")),
            ..Default::default()
        },
    ] {
        let split = split(commands.clone(), &served, &RemoteRefs::default());
        assert_eq!(
            split,
            Split {
                local: Some(commands),
                remote: None,
                hints: Default::default(),
            }
        );
    }

    let only_remote = SearchCommands {
        image_query: Some(query("ferris")),
        ..Default::default()
    };
    let split = split(only_remote.clone(), &served, &RemoteRefs::default());
    assert_eq!((split.local, split.remote), (None, Some(only_remote)));
}

#[test]
fn page_operations_run_locally_on_the_page_a_service_ref_names() {
    let refs = RemoteRefs::default();
    refs.record_remote(&response(&format!(
        "Paris (photo) (https://example.com/paris_(city))\n{} \nImage URL: https://example.com/p.jpg{BLOCK_SEPARATOR}{} AAPL 190.00 USD",
        cite("turn0image0"),
        cite("turn1finance0"),
    )));
    let commands = SearchCommands {
        open: Some(open(&[
            "turn0image0",
            "turn1finance0",
            "turn3search1",
            "https://example.org/",
        ])),
        ..Default::default()
    };
    let split = split(commands, &ServedCommands::parse(None), &refs);
    assert_eq!(
        split,
        Split {
            local: Some(SearchCommands {
                open: Some(open(&[
                    "turn0image0",
                    "turn3search1",
                    "https://example.org/"
                ])),
                ..Default::default()
            }),
            remote: Some(SearchCommands {
                open: Some(open(&["turn1finance0"])),
                ..Default::default()
            }),
            hints: [(
                "turn0image0".to_string(),
                hint("https://example.com/paris_(city)", "Paris (photo)"),
            )]
            .into(),
        }
    );
}

#[test]
fn a_page_operation_the_command_does_not_serve_goes_to_the_service() {
    let commands = SearchCommands {
        open: Some(open(&["turn0search0"])),
        ..Default::default()
    };
    let split = split(
        commands.clone(),
        &ServedCommands::parse(Some("search_query")),
        &RemoteRefs::default(),
    );
    assert_eq!((split.local, split.remote), (None, Some(commands)));
}

#[test]
fn a_ref_the_local_command_mints_again_is_the_local_one() {
    let refs = RemoteRefs::default();
    refs.record_remote(&response(&cite("turn1view0")));
    refs.record_local(&SearchResponse {
        results: Some(vec![json!({"type": "text_result", "ref_id": "turn1view0"})]),
        ..response("")
    });
    let commands = SearchCommands {
        open: Some(open(&["turn1view0"])),
        ..Default::default()
    };
    let split = split(commands.clone(), &ServedCommands::parse(None), &refs);
    assert_eq!((split.local, split.remote), (Some(commands), None));
}

#[test]
fn minted_refs_take_the_page_from_results_before_the_header() {
    let output = format!(
        "Header title (https://header.example/)\n{} text\n\u{e200}cite\u{e202}turn0search0\u{e202}turn0search1\u{e201} two refs, no page\nno header\n{}",
        cite("turn0academia0"),
        cite("turn0forecast0"),
    );
    let refs = minted_refs(&SearchResponse {
        results: Some(vec![
            json!({"ref_id": "turn0academia0", "url": "https://paper.example/", "title": "Paper"}),
            json!({"ref_id": "turn0view0", "title": "Internal Error"}),
            json!({"type": "text_result"}),
        ]),
        ..response(&output)
    });
    assert_eq!(
        refs,
        [
            (
                "turn0academia0".to_string(),
                Some(hint("https://paper.example/", "Paper"))
            ),
            ("turn0forecast0".to_string(), None),
            ("turn0search0".to_string(), None),
            ("turn0search1".to_string(), None),
            ("turn0view0".to_string(), None),
        ]
        .into()
    );
    // Text that names a ref without citing it mints nothing.
    assert_eq!(
        cited_refs("refs like \"turn0search1\" work too"),
        Vec::new()
    );
}

#[test]
fn each_part_gets_a_share_of_the_budget_by_its_operations() {
    let three = SearchCommands {
        search_query: Some(
            query("a")
                .into_iter()
                .chain(query("b"))
                .chain(query("c"))
                .collect(),
        ),
        ..Default::default()
    };
    let one = SearchCommands {
        image_query: Some(query("d")),
        ..Default::default()
    };
    assert_eq!(budget_share(Some(1000), &three, Some(&one)), Some(750));
    assert_eq!(budget_share(Some(1000), &one, Some(&three)), Some(250));
    assert_eq!(budget_share(Some(1000), &one, None), Some(1000));
    assert_eq!(budget_share(None, &one, Some(&three)), None);
    assert_eq!(budget_share(Some(1), &one, Some(&three)), Some(1));
}

#[test]
fn answers_join_as_one_service_answer() {
    let local = || {
        answer(
            "local block\n",
            Some(vec![json!({"ref_id": "turn0search0"})]),
        )
    };
    let remote = || answer("remote block", Some(vec![json!({"ref_id": "turn0image0"})]));
    assert_eq!(
        merge(Some(Ok(local())), Some(Ok(remote()))),
        Ok(Answer {
            response: SearchResponse {
                encrypted_output: None,
                output: format!("local block\n{BLOCK_SEPARATOR}remote block"),
                results: Some(vec![
                    json!({"ref_id": "turn0search0"}),
                    json!({"ref_id": "turn0image0"}),
                ]),
            },
            content: None,
        })
    );

    // A part without a block leaves the other's answer as it is.
    assert_eq!(
        merge(Some(Ok(answer(NO_TOOL_RESPONSE, None))), Some(Ok(remote()))),
        Ok(remote())
    );
    assert_eq!(
        merge(
            Some(Ok(local())),
            Some(Ok(answer(NO_TOOL_RESPONSE, Some(Vec::new()))))
        ),
        Ok(local())
    );
    assert_eq!(
        merge(
            Some(Ok(answer(NO_TOOL_RESPONSE, None))),
            Some(Ok(answer(NO_TOOL_RESPONSE, None)))
        ),
        Ok(answer(NO_TOOL_RESPONSE, None))
    );
    assert_eq!(merge(None, Some(Ok(remote()))), Ok(remote()));

    // The local images keep their place; the service's text follows them.
    let image = FunctionCallOutputContentItem::InputImage {
        image: ImageReference::Inline {
            image_url: "data:image/png;base64,AAAA".to_string(),
        },
        detail: None,
    };
    let text = |text: &str| FunctionCallOutputContentItem::InputText {
        text: text.to_string(),
    };
    let with_image = Answer {
        content: Some(vec![text("page\n"), image.clone()]),
        ..answer("page\n", None)
    };
    let joined = merge(Some(Ok(with_image)), Some(Ok(answer("remote block", None))))
        .expect("both parts answered");
    assert_eq!(
        joined.content,
        Some(vec![
            text("page\n"),
            image,
            text(&format!("{BLOCK_SEPARATOR}remote block")),
        ])
    );
    assert_eq!(joined.response.results, None);

    // A failed part fails the call, the local failure first.
    assert_eq!(
        merge(Some(Ok(local())), Some(Err("http 503".to_string()))),
        Err("http 503".to_string())
    );
    assert_eq!(
        merge(
            Some(Err("local".to_string())),
            Some(Err("remote".to_string()))
        ),
        Err("local".to_string())
    );
}
