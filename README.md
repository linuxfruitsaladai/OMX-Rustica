<p align="center">
  <img src="assets/rustica-banner.svg" alt="Rustica — the web, distilled, in Rust" width="100%" />
</p>

<h1 align="center">🦀▚ RUSTICA</h1>

<p align="center">
  <b>A private, low-resource answer engine written in Rust.</b><br />
  <sub>Classify → search SearXNG → read the pages → rank locally → stream a cited answer.<br />One native binary. No Node, no Chromium, no vector database.</sub>
</p>

---

<p align="center">
  <img src="assets/rustica-chat.png" alt="Rustica chat UI with the Omarchy PixelField skin" width="49%" />
  <img src="assets/rustica-setup.png" alt="Rustica guided first-run setup" width="49%" />
</p>

A private, low-resource AI answer engine written in Rust. It is a native
reimplementation of the core of
[Perplexica/Vane](https://github.com/BunsDev/perplexica-search-engine-ai):
classify the question, search the web through SearXNG, read the pages, rank the
useful parts, and stream a cited answer from an OpenAI-compatible model.

The original is a Next.js app that launches Chromium to scrape pages. Rustica
ships one small binary with an embedded UI. There is no Node runtime, no browser
process, no vector database and no LangChain.

## Features

- **Answer engine** — classify → search → fetch → extract → rank → cite → stream.
- **Modes** — `speed`, `balanced` and `quality` vary page count, context size
  and answer style.
- **Sources** — web, academic and discussions, selectable per request.
- **Domain filters** — pin searches to one or more sites from the composer.
- **Providers** — any OpenAI-compatible endpoint: OpenAI, Groq, OpenRouter,
  Ollama, LM Studio, Lemonade, vLLM, plus native Anthropic and Gemini support.
- **Citations** — numbered [1], [2] links tied to the sources panel.
- **Images and videos** — SearXNG media engines, rendered in the answer.
- **Widgets** — weather, stock quotes and a calculator, shown above the answer.
- **Attachments** — PDF, DOCX, TXT, Markdown, CSV, JSON and images. Extracted,
  chunked and ranked locally; images can be described by a vision model.
- **Discover** — story cards for a topic without starting a chat.
- **Server-side history** — SQLite chats, messages, uploads, chunks and sources.
- **Suggestions** — three follow-up questions generated from the conversation.
- **Settings UI** — add providers, discover models, pick defaults and toggle
  features without editing TOML.
- **Guided first run** — build, run, and the browser walks through AI, SearXNG,
  models and preferences. No config editing for normal setup.
- **Omarchy PixelField UI** — true-black surfaces, 1px rules, static Bayer-dithered
  ambient light and squared-off controls. No animation loop, no extra runtime cost.
- **Terminal** — `rustica ask` streams to stdout or returns one JSON object.

## Design

The interface uses the same OMX visual language as the rest of the desktop:
true-black OLED surfaces, electric-cyan and violet accents, a 1px pixel grid,
and a static 4×4 Bayer-dithered field behind the chrome. Everything is rendered
with CSS, so the dither texture costs no CPU and respects `prefers-reduced-motion`.

- **Type** — JetBrains Mono / Iosevka / system monospace throughout.
- **Surfaces** — `#030507` canvas, `#070b12` panels, dashed separators.
- **Accent** — cyan `#50dcc8`, violet `#bb9af7`, amber and coral for status.
- **Controls** — 2px radii, hard offset shadows, uppercase micro-labels.
- **Onboarding** — the same PixelField skin carries through the three-step wizard.

## Resource profile

Rustica is built to stay small:

| Choice | Why |
| --- | --- |
| 2 Tokio worker threads by default | no thread pool scaled to every core |
| no Chromium / JSDOM | the upstream browser scraper is the biggest RAM consumer |
| capped downloads (1.5 MB) and extracted text (12k chars) | a hostile page cannot balloon memory |
| in-memory ranking per request | no index to keep hot |
| `max_concurrent` semaphore | overload returns 429 instead of queueing |
| SQLite WAL + short-lived connections | durable history without a cache process |
| release profile: LTO, strip, panic=abort, codegen-units=1 | small binary, low overhead |

A release build with two workers measured **10.3 MB RSS idle** and **11.2 MB peak
RSS while answering** on Linux. The figure depends on the search results and
model response. Measure on your machine with:

```bash
/usr/bin/time -v ./target/release/rustica serve
```

## Requirements

- Rust 1.84 or newer (stable).
- A SearXNG instance with the JSON API enabled. SearXNG is the only external
  service Rustica needs besides the model server.
- An OpenAI-compatible chat endpoint. For a fully local setup use Ollama,
  LM Studio or Lemonade.

## Quick start

### 1. Build

```bash
cargo build --release
```

The binary is `target/release/rustica`.

### 2. Start Rustica

```bash
./target/release/rustica
```

That is the whole first run. On a fresh install Rustica opens a guided setup
page in your browser at <http://127.0.0.1:3000/setup>. You do not need to edit
a config file.

The wizard walks through three plain-language steps:

1. **Choose your AI brain.** It scans for Ollama, LM Studio and Lemonade, or
   you can paste the address of another OpenAI-compatible server. Cloud users
   can paste an OpenAI, Anthropic or Gemini key instead. The wizard discovers
   the available models and lets you pick one.
2. **Connect search.** SearXNG is a small, free search program that runs next to
   Rustica. Enter its address and press **Test search**. If it is not installed
   yet, the page links to the official guide; you can continue and add it later.
3. **Pick preferences.** Choose answer depth and turn widgets, media or document
   uploads on or off. Review the summary and press **Finish setup**.

Settings are saved to `./config.toml` with owner-only permissions. Rustica then
opens the chat. To run the wizard again at any time:

```bash
./target/release/rustica setup
```

Use `rustica serve --no-open` or `rustica setup --no-open` if you do not want
Rustica to launch a browser. The setup URL is printed when the server starts.

### 3. SearXNG must allow JSON

The wizard tests the connection, but SearXNG still needs JSON output enabled. In
its `settings.yml`:

```yaml
search:
  formats:
    - html
    - json
```

Restart SearXNG and verify:

```bash
curl 'http://127.0.0.1:8080/search?q=rust&format=json'
```

### Command-line setup (optional)

If you prefer a configuration file:

```bash
./target/release/rustica init          # writes config.toml
$EDITOR config.toml                    # set model + API key
./target/release/rustica doctor        # checks SearXNG and the LLM
./target/release/rustica serve
```

A minimal local configuration:

```toml
[search]
searxng_url = "http://127.0.0.1:8080"

[llm]
base_url = "http://127.0.0.1:11434/v1"
api_key = ""
model = "llama3.2"

[embedding]
enabled = false
```

With embeddings disabled Rustica ranks chunks lexically, which avoids a second
model and keeps CPU and memory lower. Enable an embedding endpoint for better
semantic ranking.

### 4. CLI

```bash
rustica ask "What changed in Rust 1.90?" --mode speed
rustica ask "Summarise this week in embedded Rust" --source academic --json
rustica ask "What is Rust?" --no-search
rustica doctor
```

## Configuration

All sections are optional. `rustica init` writes a fully commented
[`config.toml.example`](crates/rustica-core/config.toml.example). Environment
variables override the file:

| Variable | Overrides |
| --- | --- |
| `RUSTICA_CONFIG` | config file path |
| `RUSTICA_SEARXNG_URL` | `search.searxng_url` |
| `RUSTICA_LLM_BASE_URL` / `RUSTICA_LLM_MODEL` / `RUSTICA_LLM_API_KEY` | chat model |
| `RUSTICA_EMBEDDING_BASE_URL` / `RUSTICA_EMBEDDING_MODEL` / `RUSTICA_EMBEDDING_API_KEY` | embeddings |
| `RUSTICA_MODE` | `agent.mode` |
| `RUSTICA_DATA_DIR` | `storage.data_dir` |

Secrets may be literal, `env:NAME` or `${NAME}`. An empty key is valid for
local servers. Settings written by the UI are saved atomically with owner-only
permissions and API keys are never returned by `GET /api/config` or
`GET /api/providers`; only `has_key` is exposed.

Every provider field is described in the example config. Explicit
`[[providers]]` entries override the legacy `[llm]`/`[embedding]` sections;
when no providers are declared, Rustica derives one from each legacy section.

## API

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/` | embedded UI |
| `GET` | `/api/health` | liveness and version |
| `GET` | `/api/config` | current settings without secrets |
| `PUT` | `/api/settings` | update and persist settings |
| `POST` | `/api/config/setup-complete` | dismiss first-run setup |
| `GET` | `/api/providers` | providers, models and effective defaults |
| `GET` | `/api/providers/{id}/models` | discover models from a provider |
| `POST` | `/api/chat` | streaming answer (SSE) |
| `POST` | `/api/search` | non-streaming answer |
| `GET/POST` | `/api/chats` | list or create chats |
| `GET/PATCH/DELETE` | `/api/chats/{id}` | read, rename or delete a chat |
| `POST` | `/api/suggestions` | follow-up questions |
| `POST` | `/api/discover` | topic story feed |
| `POST` | `/api/media` | images and videos |
| `POST` | `/api/images` / `/api/videos` | media shortcuts |
| `GET` | `/api/weather` | weather widget data |
| `GET/POST` | `/api/uploads` | list or upload documents |
| `DELETE` | `/api/uploads/{id}` | delete an upload |

SSE event names are stable: `status`, `sources`, `widgets`, `media`, `token`,
`done`, `error`. The streaming response includes `x-chat-id` when a chat was
created or continued.

Example:

```bash
curl -N http://127.0.0.1:3000/api/chat \
  -H 'content-type: application/json' \
  -d '{"message":"What is Rust?","mode":"speed","sources":["web"]}'

curl http://127.0.0.1:3000/api/search \
  -H 'content-type: application/json' \
  -d '{"message":"What is Rust?"}' | jq
```

## How it works

```
crates/
  rustica-core/          library
    src/agent.rs         classify → research → rank → write
    src/llm.rs           OpenAI/Anthropic/Gemini chat, streaming and JSON
    src/provider.rs      provider registry and model discovery
    src/embed.rs         batched embeddings
    src/search.rs        SearXNG web, academic, discussion and media search
    src/scrape.rs        fetch + readability extraction + SSRF guard
    src/widgets.rs       weather, stocks and safe calculator
    src/uploads.rs       PDF/DOCX/text extraction and chunking
    src/store.rs         SQLite chats, messages, files and chunks
    src/config.rs        TOML + env configuration
    src/prompts.rs       classifier, writer, suggestions and media prompts
    src/text.rs          chunking, cosine and keyword scoring
  rustica/               binary
    src/main.rs          CLI: serve, ask, init, doctor
    src/server.rs        axum routes, SSE and concurrency limit
    web/                 embedded HTML/CSS/JS UI
```

Request flow:

1. The classifier rewrites the question into a standalone query and selects
   widgets and source categories. Greetings skip the web entirely.
2. SearXNG returns up to `max_results` hits; pages are fetched concurrently
   under a semaphore. Redirects are re-checked against private IP ranges.
3. Text is extracted, split into overlapping chunks, embedded in one batch and
   ranked by cosine similarity. On failure the lexical score is used.
4. Weather, stock and calculator widgets run concurrently and are streamed
   before the writer.
5. The top chunks are grouped per source and numbered. The writer streams a
   grounded answer that cites those numbers.

Files attached to a chat are extracted at upload time, stored in SQLite and
ranked with the same retrieval path. Image uploads are passed to a vision model
for a description when the selected chat model supports images.

## Privacy and limits

- Only HTTP(S) pages are fetched; private, loopback and link-local targets are
  blocked, including after redirects.
- Page downloads and extracted text are hard-capped. Total upload size is
  capped at 32 MiB per request and by `uploads.max_bytes`.
- Chat history stays in your local SQLite database. The UI never sends it to a
  third party other than the model provider you configure.
- Script-heavy sites may return little useful text. Rustica prefers readable
  HTML and falls back to the search snippet.
- This is an answer engine, not a general agent: it does not run code, browse
  with JavaScript, or modify files outside its data directory.

## Development

```bash
cargo fmt --all
cargo clippy --workspace --all-targets
cargo test --workspace
cargo run --release -- serve
```

Assets in `crates/rustica/web` are embedded at compile time, so rebuild after
editing HTML, CSS or JavaScript. The database lives in `storage.data_dir`
(default `./data`) and can be deleted to reset history.

## License

MIT, matching the upstream project. See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

<p align="center">
  <sub>Freshly tossed by <strong>LinuxFruitSalad-HAZK</strong> · Built on Omarchy 🐧🥗</sub>
</p>
