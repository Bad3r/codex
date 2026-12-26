# Configuration

For basic configuration instructions, see [this documentation](https://developers.openai.com/codex/config-basic).

For advanced configuration instructions, see [this documentation](https://developers.openai.com/codex/config-advanced).

For a full configuration reference, see [this documentation](https://developers.openai.com/codex/config-reference).

## Lifecycle hooks

Admins can set top-level `allow_managed_hooks_only = true` in
`requirements.toml` to ignore user, project, and session hook configs while
still allowing managed hooks from requirements and managed config layers. This
setting is only supported in `requirements.toml`; putting it in `config.toml`
does not enable managed-hooks-only mode.

## Local standalone web search

Set `CODEX_WEB_RUN_COMMAND` to the path of an executable to have it answer
selected commands from the standalone `web.run` tool. Codex runs the
executable directly without arguments or shell parsing. Use an executable
you trust. It runs with Codex's process privileges and inherits its
environment. It may receive recent conversation text in addition to search
queries and page URLs.

The executable serves `search_query`, `open`, `click`, `find`,
`screenshot`, and `time` by default. Set `CODEX_WEB_RUN_COMMAND_SERVES`
to a comma-separated list to replace that set. The list accepts all of those
commands as well as `literature_search_query`, `image_query`, `finance`,
`weather`, and `sports`. Codex uses the default set for an unset or blank
list and logs and ignores unknown names. Codex runs the local and service
parts of a mixed request concurrently and returns one answer. A local-only
request does not contact the service. Page operations on a service reference
without a known URL still go to the service.

The executable reads a JSON
[`SearchRequest`](../codex-rs/codex-api/src/search.rs) from stdin until EOF.
Its optional `input` field may contain recent user and assistant text.
Codex can add a `refs` object that maps each referenced ID with a known
service page to its URL and title, for example
`{"turn0image0":{"url":"https://example.com/","title":"Example"}}`.

On success, print one JSON
[`SearchResponse`](../codex-rs/codex-api/src/search.rs) to stdout and exit
with status zero. The response requires an `output` string and accepts
optional `encrypted_output` and `results` fields. It can also include a
`content` array for model-facing text and images. Each item is
`{"type":"input_text","text":"Page text"}` or
`{"type":"input_image","image_url":"data:image/png;base64,..."}`. Use an
inline base64 data URL for PNG, JPEG, GIF, or WebP images. Codex uses the
array in place of the local `output` for the model only when it contains
an image. When the array contains only text, Codex uses `output`.

Codex gives the local command 180 seconds to read the request and return
its output. A timeout, an invalid response, or a failure in either part of
a mixed request fails the entire call. For a nonzero exit, Codex uses
nonempty stderr as the error message, subject to its error length limit.
Avoid printing secrets to stderr because the model can see that message.

New successful calls save the reference routing information in the rollout
for resume. Paginated resume restores reference information from its retained
history window. Older rollouts without this information retain their existing
behavior.
