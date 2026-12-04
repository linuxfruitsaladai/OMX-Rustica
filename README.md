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

## Install

Rustica is one native binary with an embedded UI. It is not a container, a
Node project, or a browser wrapped in a trench coat. But it does have two
appetites: **a SearXNG search engine** for finding pages, and **an
OpenAI-compatible model server** for turning those pages into a cited answer.

| Piece | What it does | Required? |
| --- | --- | --- |
| **Rustica** | The binary, API, UI and your local chat database | Yes |
| **SearXNG** | Searches the web without an ad-tech middleman | Yes, with JSON enabled |
| **Model server** | Ollama, LM Studio, Lemonade, or a cloud API | Yes, unless you like answers made of vibes |
| Docker | Not invited to this cookout | No |
| Node, Chromium, Python | Not needed by Rustica itself | No |
| Vector database | Ranking happens in memory, per request | No |

Rustica keeps its footprint small deliberately: two Tokio workers by default,
capped page downloads, lexical fallback when embeddings are off, and an
embedded UI. The price of admission is a Rust toolchain and two sensible
neighbours on localhost.

### The 30-second version

If SearXNG is already running with JSON enabled and a model server is already
listening, this is the whole ceremony:

```bash
git clone https://github.com/linuxfruitsaladai/OMX-Rustica.git
cd OMX-Rustica
cargo build --release
./target/release/rustica
```

Your browser should open at <http://127.0.0.1:3000/setup>. The three-step
wizard does the rest. If you are starting from zero, keep reading; the next
sections explain the two services Rustica is about to interrogate.

### 1. Install the Rust toolbox

Rustica needs **Rust 1.84 or newer**. The repository pins the stable toolchain
in [`rust-toolchain.toml`](rust-toolchain.toml), so `rustup` users get the right
one automatically. You also need a C compiler and linker because the bundled
SQLite is compiled from source. No separate SQLite development package is
needed.

#### Omarchy / Arch Linux

```bash
sudo pacman -S --needed base-devel rustup git
rustup default stable
cargo --version
```

`base-devel` supplies `cc`, `make` and friends. If `rustup` is already managed
by `mise` or another tool, just verify that `cargo --version` prints 1.84 or
newer and skip the second line.

#### Debian / Ubuntu

```bash
sudo apt update
sudo apt install -y build-essential curl git
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"
```

#### Fedora

```bash
sudo dnf group install -y "Development Tools"
sudo dnf install -y curl git
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"
```

#### macOS

```bash
xcode-select --install
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"
```

#### Windows

Install Rust with [rustup](https://rustup.rs/) and the **Desktop development
with C++** workload from Visual Studio Build Tools, then use PowerShell:

```powershell
winget install Rustlang.Rustup
rustc --version
```

If `cargo` argues about an old compiler, `rustup update stable` usually ends
the argument.

### 2. Build Rustica

```bash
git clone https://github.com/linuxfruitsaladai/OMX-Rustica.git
cd OMX-Rustica
cargo build --release
```

The first build downloads a small quarry of crates and compiles SQLite, so it
takes a few minutes. Later builds are quick. The result is a roughly 11 MB
binary at `target/release/rustica` with the HTML, CSS and JavaScript already
baked in.

Run it straight from the checkout:

```bash
./target/release/rustica
```

Or put it on your `PATH` with Cargo:

```bash
cargo install --path crates/rustica --locked
rustica --version
```

The Cargo route installs to `~/.cargo/bin` (usually already on `PATH` for
rustup users). If you prefer a more traditional address:

```bash
install -Dm755 target/release/rustica "$HOME/.local/bin/rustica"
```

Make sure `~/.local/bin` is on your `PATH`, then open a new terminal and run
`rustica --version`.

### 3. Give it a search engine: SearXNG

SearXNG is a self-hosted metasearch engine. Rustica asks it for results, then
fetches and reads the pages itself. There is no built-in web search and no
Google API key hiding in a drawer. **SearXNG is mandatory**, and its JSON API
must be switched on.

On Omarchy or Arch, the shortest native route is the AUR package:

```bash
yay -S searxng-git
sudo systemctl enable --now searxng
```

Use another AUR helper if that is your thing. On other distributions, use the
official [native installation guide](https://docs.searxng.org/admin/installation.html);
you do not need Docker, and Rustica never talks to Docker.

First, confirm SearXNG is awake:

```bash
curl -fsS 'http://127.0.0.1:8080/' | head -n 3
```

Next, enable JSON output. Most packages put the config at
`/etc/searxng/settings.yml` (if yours lives elsewhere, edit that instead):

```bash
sudo cp /etc/searxng/settings.yml /etc/searxng/settings.yml.bak
sudoedit /etc/searxng/settings.yml
```

Merge these keys into the existing `server:` and `search:` sections. Do not
create duplicate sections if they are already there.

```yaml
server:
  # Keep this true on a public instance. Set false only for localhost/trusted LAN.
  limiter: false

search:
  formats:
    - html
    - json
```

Restart it and ask for JSON:

```bash
sudo systemctl restart searxng
curl -fsS 'http://127.0.0.1:8080/search?q=rust&format=json' | head -c 200
```

You want a blob of JSON beginning with `{"query":...}`. If you get HTML, a
403, or a polite refusal, JSON is not enabled or the limiter is still blocking
API requests. Fix that before blaming Rustica.

Rustica expects the base address, not the `/search` endpoint:

```text
http://127.0.0.1:8080
```

> **Security note:** a limiter-free SearXNG on the open internet is a free
> proxy for bots. Only disable the limiter on a local or trusted instance, or
> keep the limiter on and place SearXNG behind a reverse proxy that allows
> Rustica's API requests.

### 4. Hatch an AI brain

Any OpenAI-compatible chat endpoint will do. Rustica can also speak native
Anthropic and Gemini APIs. For the low-RAM lifestyle, start local.

#### Ollama (recommended for a local first run)

```bash
sudo pacman -S --needed ollama
sudo systemctl enable --now ollama
ollama pull llama3.2:1b
curl -fsS http://127.0.0.1:11434/v1/models | head -c 200
```

The `1b` model is the house salad: about 1.3 GB, friendly to 8 GB machines,
and quick enough to feel alive. A 3B model is a better sandwich if you have
8 GB of RAM to spare; a 7B model is the cheeseburger and wants 16 GB or more.
The wizard lists whatever you have pulled and lets you pick.

Ollama's OpenAI-compatible base URL is:

```text
http://127.0.0.1:11434/v1
```

No API key is required for a local Ollama, LM Studio, or Lemonade server.

#### LM Studio

```bash
sudo pacman -S --needed lmstudio   # Omarchy repo; on plain Arch use AUR or LM Studio's AppImage
```

Open LM Studio, download a model, load it, then start the local server from
the **Developer** tab. The default base URL is:

```text
http://127.0.0.1:1234/v1
```

#### Lemonade

```bash
sudo pacman -S --needed lemonade-server
```

Start Lemonade, load a model, and leave its server running. Its
OpenAI-compatible base URL is:

```text
http://127.0.0.1:13305/api/v1
```

#### Cloud providers

Paste an OpenAI, Anthropic, Gemini, Groq, OpenRouter, or other compatible
endpoint and key into the wizard. Rustica stores the key in `config.toml` with
owner-only permissions and never returns it from the config or provider APIs.

| Provider | Example base URL |
| --- | --- |
| OpenAI | `https://api.openai.com/v1` |
| Anthropic | use the Anthropic provider type in the wizard |
| Gemini | use the Gemini provider type in the wizard |
| Groq | `https://api.groq.com/openai/v1` |
| OpenRouter | `https://openrouter.ai/api/v1` |

For keyless-in-the-file setups, a key may be written as `env:OPENAI_API_KEY`
or `${OPENAI_API_KEY}` in `config.toml`. The wizard will not create env
references for you; it writes the literal key you paste into that owner-only
file.

### 5. First flight

```bash
rustica
```

On a fresh install Rustica starts the server at
<http://127.0.0.1:3000>, opens your browser, and redirects to
<http://127.0.0.1:3000/setup>. The wizard walks through:

1. **AI brain** — detects Ollama, LM Studio and Lemonade, or accepts any
   OpenAI-compatible endpoint and discovers its models.
2. **Search** — accepts your SearXNG URL and runs a real test search.
3. **Preferences** — answer depth, widgets, media, uploads, and optional
   embeddings. Embeddings improve ranking but cost a second model and more RAM.

Press **Finish setup**. Rustica writes `./config.toml` next to the directory
you launched it from, creates `./data/` for SQLite and attachments, and drops
you into the chat.

If the browser does not open, copy the URL printed in the terminal. To stop
Rustica from trying, run:

```bash
rustica serve --no-open
# or, exactly equivalent for one launch:
RUSTICA_NO_BROWSER=1 rustica serve
```

To revisit the wizard later:

```bash
rustica setup
```

### Headless and remote machines

Rustica has no login screen and is meant to stay on localhost. On a remote
box, bind it to loopback and forward the port over SSH:

```bash
# on the server
rustica serve --no-open

# on your laptop
ssh -N -L 3000:127.0.0.1:3000 you@server
```

Then open <http://127.0.0.1:3000/setup> on your laptop. Do not bind Rustica to
`0.0.0.0` on a public interface unless an authenticating reverse proxy is
standing in front. It is a personal answer engine, not a public search bunker.

### Run it as a user service

If you want Rustica waiting quietly after login, create a systemd user unit.
Adjust `WorkingDirectory` if your checkout lives somewhere else:

```bash
mkdir -p ~/.config/systemd/user
cat > ~/.config/systemd/user/rustica.service <<'EOF'
[Unit]
Description=Rustica answer engine
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=%h/Projects/OMX-Rustica
ExecStart=%h/.cargo/bin/rustica serve --no-open
Restart=on-failure
RestartSec=2
Environment=RUSTICA_NO_BROWSER=1

[Install]
WantedBy=default.target
EOF
systemctl --user daemon-reload
systemctl --user enable --now rustica
systemctl --user status rustica
```

Logs are on tap with:

```bash
journalctl --user -u rustica -f
```

If `ExecStart` points at `~/.local/bin/rustica` instead, change that one line.
Keep `WorkingDirectory` pointed at the folder containing your `config.toml` and
`data/`, or Rustica will cheerfully create a new pair somewhere else.

### Updating

```bash
cd OMX-Rustica
git pull --ff-only
cargo build --release
cargo install --path crates/rustica --locked --force
systemctl --user restart rustica   # only if you installed the unit
```

The UI assets are compiled into the binary, so yes, you really do need to
rebuild after pulling. `config.toml` and `data/` are left alone.

### Troubleshooting

| Symptom | Likely gremlin | Fix |
| --- | --- | --- |
| `rustica: command not found` | `~/.cargo/bin` or `~/.local/bin` is not on `PATH` | Reopen the shell, or export the directory containing the binary |
| Build fails looking for `cc` or `linker` | No C toolchain | Install `base-devel` / `build-essential` / Visual Studio Build Tools |
| `rustup` picks an old compiler | Default toolchain is stale | `rustup default stable`, then `rustup update stable` |
| Browser does not open | Headless session, no `xdg-open`, or browser blocked | Open the printed URL manually; use `--no-open` if needed |
| Provider test fails | Server asleep, wrong base URL, or missing key | Check `curl http://YOUR_HOST/v1/models`; local URLs usually end in `/v1` |
| SearXNG test returns 403 or HTML | JSON disabled or limiter blocking | Add `json` to `search.formats`, set `server.limiter: false` locally, restart |
| `/` keeps redirecting to `/setup` | Config is missing or incomplete | Run `rustica doctor`, then `rustica setup` |
| A chat starts then dies with a provider error | Model crashed, bad key, or the endpoint is not OpenAI-compatible | Check the terminal and the provider's own logs |
| `Address already in use` | Something else is wearing port 3000 | `ss -ltnp 'sport = :3000'`, then use `--port 3100` |
| Settings vanished | Rustica was launched from a different directory | Run `pwd; ls -l config.toml`, or pass `--config /absolute/path/config.toml` |
| Fans sound like a tiny airport | Big model, quality mode, embeddings on | Use `speed`, disable embeddings, pick a smaller model |

Useful diagnostics:

```bash
rustica doctor
rustica --version
curl -fsS 'http://127.0.0.1:8080/search?q=test&format=json' | head -c 120
curl -fsS http://127.0.0.1:11434/v1/models | head -c 120
ss -ltnp | grep -E ':(3000|8080|11434|1234|13305)'
```

### Command-line setup (optional)

The browser wizard is the intended path. If you prefer a file and a text
editor:

```bash
rustica init          # writes a fully commented config.toml
$EDITOR config.toml
rustica doctor        # checks SearXNG and the model endpoint
rustica serve
```

A minimal local configuration for Ollama:

```toml
[search]
searxng_url = "http://127.0.0.1:8080"

[llm]
base_url = "http://127.0.0.1:11434/v1"
api_key = ""
model = "llama3.2:1b"

[embedding]
enabled = false
```

With embeddings disabled Rustica ranks chunks lexically, which avoids a second
model and keeps CPU and memory lower. Enable an embedding endpoint for better
semantic ranking.

### Terminal side door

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
