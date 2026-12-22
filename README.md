# wasm-ide

`wasm-ide` is a browser-based IDE for competitive programming. It compiles and
runs code in a Web Worker, stores workspaces in the browser filesystem, and can
optionally connect to remote evaluation and contest systems.

## Using a precompiled release

Download `wasm-ide.tar.gz` or `wasm-ide.zip` from the
[latest release](https://github.com/olimpiadi-informatica/wasm-ide/releases/latest),
extract it into a directory served by your web server, and adjust `config.json`
as needed.

The application must be served over HTTPS; opening `index.html` directly is not
supported. It also requires cross-origin isolation, so every response must
include these headers:

```text
Cross-Origin-Embedder-Policy: require-corp
Cross-Origin-Opener-Policy: same-origin
```

Compiler archives in the release are Brotli-compressed. Requests for
`/compilers/<language>.tar` must be served from the corresponding `.tar.br`
file with Brotli content encoding. For example, an nginx server with the
[`ngx_brotli`](https://github.com/google/ngx_brotli) module can use:

```nginx
server {
    listen 80;
    server_name _;

    root /path/to/wasm-ide;
    index index.html;

    add_header Cross-Origin-Embedder-Policy require-corp always;
    add_header Cross-Origin-Opener-Policy same-origin always;

    location / {
        try_files $uri $uri/ =404;
    }

    location /compilers/ {
        brotli_static on;
    }
}
```

Use HTTPS for a public deployment. TLS configuration is omitted from this
minimal example.

## Configuration

The frontend loads `config.json` from the web root at startup. The release
archive includes a ready-to-use configuration; source builds use `config.json`
when present and otherwise fall back to [`config.example.json`](config.example.json).

The main fields are:

- `title`: an optional window/tab title for the application. Set to `null`
  or omit to preserve the default title.
- `default_language`: an optional programming language name (e.g., `"C++"`).
  When `null` or omitted, new users are prompted on first load to choose their
  default programming language.
- `default_templates`: a map from language name (e.g., `"C++"`, `"Python3"`) to
  an initial `code` directory map for new local workspaces. Languages not listed
  fall back to an empty `main.<ext>` file.
- `default_stdin`: initial `stdin` files for new local workspaces. Each entry
  maps a filename to either a UTF-8 string or an array of bytes.
- `remote_eval`: an optional endpoint for a remote evaluation backend. Set it
  to `null` to use only the in-browser backends.
- `contest`: an optional contest-system connection. Set it to `null` when no
  contest integration is needed.
- `auto_init_contest_tasks`: whether to automatically create non-deletable
  workspaces for all contest tasks using the default language when a contest
  integration is configured (defaults to `true`).
- `default_locale`: the initial interface language. A locale previously selected
  by the user takes precedence; set this field to `null` to use the browser
  language.
- `default_settings`: default values for user settings. It can contain any
  subset of the settings stored by wasm-ide; omitted values use the built-in
  defaults. These values are used only when the browser has no saved settings.
- `compilers`: the generated map of compiler archive names to their
  uncompressed sizes. Preserve this field in a precompiled release. Source
  builds generate it from the archives in `compilers/`.

Contest configuration is internally tagged. For CMS:

```json
{
  "contest": {
    "type": "cms",
    "endpoint": "https://cms.example"
  }
}
```

For Terry, use `"type": "terry"` with the appropriate endpoint. Only one
contest system can be configured at a time.

## Embedding in an iframe

`wasm-ide` can be embedded in a same-origin `<iframe>` and controlled via
`window.postMessage` (allowing one deployment to serve multiple contests).
The host page must serve the same `Cross-Origin-Embedder-Policy: require-corp`
and `Cross-Origin-Opener-Policy: same-origin` headers.

- **Handshake mode (`?embed=1`)**: `wasm-ide` posts `{ "type": "embed_ready" }`
  and waits for `init` before registering remote backends, initializing contest
  integration, or mounting the editor.
- **Runtime-only mode**: when framed without `?embed=1`, `wasm-ide` boots from
  `config.json`, posts `{ "type": "ready", ... }`, and accepts runtime commands.

```js
window.addEventListener("message", (event) => {
  if (event.origin !== window.location.origin || event.source !== iframe.contentWindow) return;
  const msg = event.data;
  if (msg.type === "embed_ready") {
    iframe.contentWindow.postMessage({
      type: "init",
      namespace: "contest-2026",
      workspace: "task-a",
      language: "C++",
      files: { "main.cpp": "#include <iostream>\nint main() { std::cout << 42; }\n" },
      stdin: { "input.txt": "" },
      overwrite_files: true,
      ui: { handle_submit: true, show_workspace_selector: false, score: { current: 0, max: 100 } }
    }, window.location.origin);
  } else if (msg.type === "submit") {
    // Forward msg.files / msg.primary_file / msg.language to your grader, then:
    iframe.contentWindow.postMessage({
      type: "submit_result",
      ok: true,
      score: 100,
      message: "Accepted"
    }, window.location.origin);
  }
});
```

### Messages

**Parent → Iframe**:
- `init`: `{ config?, namespace?, workspace?, language?, files?, stdin?, overwrite_files?, ui? }`
- `set_files`: `{ files?, stdin?, replace?, open_file? }`
- `get_files`
- `set_workspace`: `{ name, language?, files?, stdin?, overwrite_files? }`
- `set_ui`: `{ show_workspace_selector?, show_settings?, show_submit?, handle_submit?, submit_disabled?, score?, statement_url?, show_statement? }`
- `run` / `stop`
- `submit_result`: `{ ok, score?, message?, error? }`

**Iframe → Parent**:
- `embed_ready`
- `ready`: `{ workspace, language, languages }`
- `files`: `{ workspace, language, primary_file, open_file, files, stdin }`
- `run_finished`: `{ workspace, language, ok, error, stdout, stderr, compile_stderr }`
- `submit`: `{ workspace, task, language, primary_file, files }`
- `error`: `{ message }`

## Evaluation backends

By default, wasm-ide compiles and runs C, C++, Python, Rust, Java, and
JavaScript locally in the browser. Additional languages can be made available
through a remote evaluator by setting `remote_eval` in `config.json`.

The recommended remote evaluator is `eval-server` from
[`olimpiadi-informatica/task-maker-rust`](https://github.com/olimpiadi-informatica/task-maker-rust).
Remote evaluation does not support streaming input or language-server features.

## Compiling from source

Install [Rust](https://rustup.rs/) and ensure `~/.cargo/bin` is in `PATH`. The
repository's toolchain file selects stable Rust and the WebAssembly target; then
install Trunk:

```bash
rustup target add wasm32-unknown-unknown
cargo install --locked trunk
```

The build also requires `npm`, `jq`, and `brotli` in `PATH`.

Download the `.tar.br` compiler archives from
[`olimpiadi-informatica/wasm-compilers`](https://github.com/olimpiadi-informatica/wasm-compilers/releases)
and place them in `compilers/`. With the GitHub CLI installed, this can be done
with:

```bash
mkdir -p compilers
gh release download --repo olimpiadi-informatica/wasm-compilers \
  --dir compilers --pattern '*.tar.br'
```

Optionally create `config.json` to override the example configuration, then
build the production bundle:

```bash
trunk build --release
```

The complete static application is written to `dist/`. Serve that directory
with the headers and Brotli handling described above.

## Adding a translation

Translations are stored as JSON files in
[`frontend/locales`](frontend/locales). To add a language:

1. Copy [`frontend/locales/en.json`](frontend/locales/en.json) to a file named
   after the new locale.
2. Translate the values while preserving every key and placeholder such as
   `{{score}}`.
3. Add the locale to the `locales` list in
   [`frontend/Cargo.toml`](frontend/Cargo.toml).
4. Rebuild the frontend and check the new language in the interface.

## Adding a contest integration

Contest integrations live in
[`frontend/src/contest_api`](frontend/src/contest_api). Start with the module
documentation in
[`frontend/src/contest_api/mod.rs`](frontend/src/contest_api/mod.rs), which
describes the extension process and the `ContestAPI` contract.

In short, a new integration needs a protocol-specific module, a
`ContestConfig` variant, an implementation of the `ContestAPI` trait, and a
constructor entry in `contest_api::init`. The existing CMS and Terry modules are
working examples.
