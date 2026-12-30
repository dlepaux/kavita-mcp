# kavita-mcp

[![M8ven Score](https://m8ven.ai/badge/mcp/dlepaux-kavita-mcp-da6n4s?v=50decdc9e71c09a547499a3b7e310971)](https://m8ven.ai/mcp/dlepaux-kavita-mcp-da6n4s?s=readme)

An [MCP](https://modelcontextprotocol.io) server that lets each person in a household search their own
[Kavita](https://www.kavitareader.com) libraries from a chat, and send books to their Kindle. It
acts as that person, with their own Kavita API key, and sends nothing until they confirm in the chat.

Every sentence a person reads is in the language they wrote in, or in their own when this build has no
file for it: English and French today, and [another is one JSON file](#add-a-language).

## Tools

| Tool | What it does |
|------|--------------|
| `search_library` | The books in the caller's libraries matching a title, a series or an author, or [every book](#what-a-search-finds) when no query is given. It says how many match and in which languages, then lists them 50 to a page, each with a short handle, its author, language, library, format and size, and, for a person with a Kindle, whether it can go to it. Read-only. |
| `send_to_kindle` | Sends up to 10 books, named in `handles` by the handles from the caller's own searches, to the caller's Kindle registered in Kavita. It first asks the person to confirm (MCP form elicitation), [once for all the books](#several-books-one-question); a client that cannot ask sends nothing. A question left unanswered ends after 4 minutes with a reply that says so and nothing sent, so give the client a shorter timeout of its own. A book sent recently is [not sent twice](#a-book-is-sent-once). |

### What a search finds

A search reads every series the person can see in Kavita, and the title, authors and language of each
book in it, so a book is found by its own title even when its series is named differently.

- The order of the words, accents, case, apostrophes and the dots of initials don't matter, and an
  author is found whether the book file says "Liu Cixin", "Cixin Liu" or "Liu, Cixin" (which Kavita
  splits into two people).
- A book that only comes close, such as one with a word that starts the same, is listed last and counted
  apart.
- A language or an author the book file doesn't name reads "unknown". Correct it in Kavita.
- Nothing is cut silently: the answer gives the total, and which page to ask for next. If Kavita
  can't read some of the series, the answer says how many.

Kavita gives the books of one series at a time, so a person's first search reads their whole library,
about 8 seconds for 1,000 books. It is then kept in memory, per person, for 6 hours. The list of series
is read again on every search, so a book Kavita added, or a series whose length changed, shows at once.
Any other correction, such as an author or a language, shows within those 6 hours, or after a restart.

This needs Kavita 0.9.1.4 or later.

### Several books, one question

The question lists the books that can go, and says first which cannot and why: a format a Kindle does not
take, a book over the size limit, or one sent recently. When none can go, nothing is asked.

After a yes, each book is its own Kavita call and its own email, one after the other, so the size limit is
per book, and one failure does not stop the others. The answer names what was sent, what was not and why,
and what may have been. A handle that is unknown or expired stops the call before the question. A book
given twice counts once.

Kavita can take minutes per book. kavita-mcp starts no send that could end more than 530 seconds after the
call began, the question included, and names the books it had no time for. So give the client's tool call a
timeout of 540 seconds or more, or it may stop waiting before it hears what was sent.

### A book is sent once

A book can take minutes to reach a Kindle, and "try again" makes a model send it all again. So
kavita-mcp remembers each send, per book and per Kindle:

| Since the last send | A repeat |
|---------------------|----------|
| under 5 minutes | is refused |
| 5 minutes to 24 hours | is sent only with `again: true`, and the confirmation says it is another copy |
| over 24 hours | is an ordinary send |

The rule is per book: in one call, a recent repeat is held back and the other books go. A refusal says
which book was held back, and when it was sent. A send Kavita refused (a 4xx) is
forgotten, so it can be tried again at once. One that ended in a timeout or a 5xx counts as sent, since
the mail may have left. Set `KAVITA_MCP_SENT_FILE` on a volume, or a restart forgets every send.

Both tools take an optional `language`: the code of the language the person wrote in. What the person
reads is worded in it when `locales/` has that language, and in their own language otherwise. A
region or script is dropped first (`en-US` is `en`), and a blank value counts as no language.

The caller is whoever holds the bearer token. Their Kavita key, libraries and usual language come
from configuration; the key and the libraries never come from a tool argument.

## Routes

All on `KAVITA_MCP_ADDR`.

| Route | Auth | Purpose |
|-------|------|---------|
| `/mcp` | `Authorization: Bearer <token>` | Streamable HTTP MCP |
| `/metrics` | none | Prometheus counters |
| `/healthz` | none | Answers `ok`. The image is distroless, so it has no healthcheck of its own. |

`/metrics` and `/healthz` are unauthenticated: publish only `/mcp` beyond your private network.

## Configuration

| Variable | Default | Meaning |
|----------|---------|---------|
| `KAVITA_URL` | required | Kavita's base URL, e.g. `http://kavita:5000` |
| `KAVITA_MCP_IDENTITIES` | required | Path to the identities file below |
| `KAVITA_MCP_KEY_<PROFILE>` | required, one per identity | That person's own Kavita API key, sent only as the `x-api-key` header. `<PROFILE>` is the profile upper-cased. Use a full API key, not an OPDS or an image-only key. |
| `KAVITA_MCP_ADMIN_NAME` | unset | The name people are told to contact when Kavita needs fixing ("Tell Bob."). Unset, the sentences say "your Kavita admin". At most 64 characters. |
| `KAVITA_SEND_SIZE_LIMIT_BYTES` | `26214400` | A book at or over this size is refused. Match Kavita's own email size limit. |
| `KAVITA_MCP_SENT_FILE` | unset | Where recent sends are remembered, such as `/data/sent.json`. Unset, they are in memory only. The image's `/data` is writable by its user. |
| `KAVITA_MCP_RESEND_COOLDOWN_SECONDS` | `300` | How long a repeat is refused, even with `again: true`. Keep it above 190, the time Kavita gets to answer, or a repeat can go out while the first send is still running. |
| `KAVITA_MCP_RESEND_WINDOW_SECONDS` | `86400` | How long a repeat needs `again: true`. Not under the cooldown. |
| `KAVITA_MCP_ADDR` | `0.0.0.0:8080` | Listen address |
| `RUST_LOG` | `info` | Log filter ([`tracing-subscriber` syntax](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html)) |

The server refuses to start when a required variable is empty, the identities file is invalid, an
identity has no key, a `KAVITA_MCP_KEY_*` variable has no identity, or the sent file cannot be read
or written. A damaged sent file is only logged and counted.

The identities file, one entry per person (see [`examples/identities.yml`](examples/identities.yml)):

```yaml
- profile: alice          # [a-z0-9], 1 to 32 characters
  token_sha256: 10fe24a7…  # SHA-256 of Alice's bearer token, 64 hex characters
  language: fr            # a code from locales/: en, fr
  libraries: [Romans, Comics]   # Kavita library names, exactly as Kavita shows them
  kindle: true            # optional, default true; false for a person with no Kindle
```

With `kindle: false`, search results carry no Kindle field and `send_to_kindle` answers that the
person has no Kindle, without calling Kavita. Give such a person a chat without `send_to_kindle`:
search_library's description and the server's instructions never mention a Kindle, so nothing they
read offers one.

Make a token and its hash with `token=$(openssl rand -hex 32); printf %s "$token" | sha256sum`. The
token goes to that person's chat client; only the hash goes in the file.

Kavita must have email set up for devices, and each person must have their Kindle registered as a
device in their own Kavita account, with Kavita's sender address approved in their Amazon account.

## Running

Images for `linux/amd64` and `linux/arm64` are published to `ghcr.io/dlepaux/kavita-mcp`.

```bash
docker run -d --name kavita-mcp -p 8080:8080 \
  --env-file examples/kavita-mcp.env \
  -v "$PWD/examples/identities.yml:/config/identities.yml:ro" \
  -v kavita-mcp-data:/data \
  ghcr.io/dlepaux/kavita-mcp:latest
```

[`examples/kavita-mcp.env`](examples/kavita-mcp.env) holds placeholders: replace every value. The
container runs as a non-root user (uid 65532), so the identities file must be readable by it.

Then point an MCP client that supports form elicitation at `http://<host>:8080/mcp` with the header
`Authorization: Bearer <that person's token>`.

## Security model

- **Bearer to identity.** A request to `/mcp` is served only when its bearer token's SHA-256 matches
  an identity, compared in constant time. Tokens are never stored in clear. A refused token is
  counted in `kavita_mcp_auth_failures_total`.
- **Each person acts as themselves.** Every Kavita call uses the caller's own key, in the `x-api-key`
  header and never in a URL, so Kavita applies that person's own permissions.
- **Only the person's libraries.** A series outside the libraries configured for the caller is dropped
  before its books are read, even when Kavita returns it (and counted in
  `kavita_mcp_search_skipped_total` when the search names that series, or when a configured library is
  missing from what Kavita lists, as after a rename).
  `send_to_kindle` accepts only a handle minted by the caller's own search in the last 60 minutes;
  a chapter id, a made-up handle or another person's handle is refused before Kavita is called. So
  kavita-mcp sends only books that appeared in that person's search of their configured libraries.
- **Nothing sent without a yes.** The format, size and Kavita's email setting are checked before
  asking; the send happens only after the person accepts, and not if the call was cancelled first.
- **One chapter per Kavita call**, at most 10 books per question, and never a whole series.
- **What it never logs or returns:** bearer tokens, Kavita keys and Kindle email addresses (the
  address is dropped while Kavita's answer is decoded, so it is never held). Kavita's own error text
  is never shown to the person; a short, control-stripped excerpt of it may be logged.
- **Book metadata is data.** Titles and names from book files are stripped of control characters
  and length-capped, and the server's instructions tell the model to treat them as data.

## Add a language

Everything a person reads is in [`locales/`](locales/), one JSON file per language. Text only the model
reads (tool descriptions), logs and metric names stay in English in the code.

1. Copy `locales/en.json` to `locales/<code>.json`, where the code is ISO 639-1.
2. Translate each value. Keep every `{placeholder}`: you may move it, but not rename or drop it.
   - `admin_named` and `no_kindle_named` are used when `KAVITA_MCP_ADMIN_NAME` is set, the
     `_unnamed` keys when it is not.
   - `{tell}` is filled with the `admin_named` or `admin_unnamed` sentence.
   - `decimal_mark` and `size` write a file size, such as `2.1 MB`.
3. Add one line for the file to `LOCALES` in `src/locale.rs`.
4. Run `cargo test`. The completeness test lists every missing or extra key, changed placeholder and
   empty value.

There is no fallback to English: a translation the test accepts is complete. An identity whose
`language` has no file refuses to start.

## Metrics

These counters carry a `kind` label, and every kind exists at zero from start-up, so an alert can
read the first increase.

| Counter | Kinds |
|---------|-------|
| `kavita_mcp_kavita_failures_total` | `unreachable`, `http_5xx`, `key_rejected`, `kavita_refused`, `email_off` |
| `kavita_mcp_request_failures_total` | `elicitation_unsupported` |
| `kavita_mcp_auth_failures_total` | `mcp_token` |
| `kavita_mcp_search_skipped_total` | `library_not_granted` (Kavita and the configuration disagree: worth an alert) |
| `kavita_mcp_send_skipped_total` | `unknown_handle`, `no_kindle`, `format`, `too_large`, `already_sent`, `declined`, `unanswered`, `not_tried` (the call ran out of time or was cancelled). Counted per book |
| `kavita_mcp_language_skipped_total` | `unsupported_language` (the model named a language with no file in `locales/`, so the person read their own) |
| `kavita_mcp_sent_total` | `kindle` (a book Kavita accepted to send; no label names the person) |
| `kavita_mcp_state_failures_total` | `sent_file` (`KAVITA_MCP_SENT_FILE` was damaged at start-up, or a send was not written to it) |

Every answered tool call is counted too, by `tool`, also from zero:

| Series | What |
|--------|------|
| `kavita_mcp_tool_calls_total` | calls, by `outcome` |
| `kavita_mcp_tool_duration_seconds` | histogram of the time taken, without the wait for the person's confirmation |
| `kavita_mcp_tool_answer_bytes` | histogram of the size of the answer's text |

| Tool | Outcomes |
|------|----------|
| `search_library` | `found`, `found_more`, `close`, `not_found`, `incomplete`, `failed` |
| `send_to_kindle` | `sent`, `partial`, `declined`, `unanswered`, `already_sent`, `no_kindle`, `unknown_handle`, `which_kindle`, `format`, `too_large`, `bad_count`, `not_tried`, `cannot_ask`, `maybe_sent`, `failed` |

A `send_to_kindle` call has one outcome: `sent` when every book went, `partial` when some did, otherwise the
gravest reason none did. `failed` is a backend that failed, which the counters above split by cause. No label names a person or
a title.

## Development

```bash
cargo fmt --all -- --check && cargo clippy --all-targets -- -D warnings && cargo test
bash scripts/set-version.test.sh
```

Kavita is a wiremock server inside every test, so the suite needs nothing external and nothing in
it can send a book. Releases are semantic-release on `main`; a release publishes the image.

## Contributing

See [contributing.md](contributing.md) and the [code of conduct](code-of-conduct.md). Report a
security problem privately, as [security.md](security.md) explains; changes are in
[changelog.md](changelog.md).

## License

[MIT](LICENSE)
