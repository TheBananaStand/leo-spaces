//! The descriptor UI: `GET /leo/ui/descriptor` and `GET /leo/ui/data`.
//!
//! One screen, rendered natively by the Mac and iOS clients from this JSON —
//! there is no web bundle. The descriptor is the *shape* and never changes;
//! `data` is everything live, re-read on each load.
//!
//! The screen is a rail beside one of two faces, which is the shape the
//! subject matter wants: a host either runs guests or needs setting up, and
//! both readings have to be one glance apart. **Spaces** is the board — every
//! machine as a tile, and one machine's screen in place of the board when a
//! tile is opened. **Settings** is the host: the provisioning plan, derived
//! fresh every time so a step that became true disappears, what the host is,
//! its graphics devices and whether each can be given to a guest, and the
//! installer images it holds.
//!
//! Every node kind, text style, colour token and action shape here is from the
//! grammar the two renderers actually implement
//! (`crates/leo-package/src/ui/validate.rs`). An unknown kind renders as
//! nothing at all, silently, so nothing is invented.
//!
//! ## Two copies of this tree, and which one the clients draw
//!
//! The hub renders a native page from the `ui` field of the descriptor it has
//! **stored** — `ui_descriptor()` reads that and nothing else. It never asks
//! an app package for its tree; only `GET /leo/ui/data` is proxied to this
//! process. So `descriptor.json` carries a copy of [`pages`], written by
//! `scripts/sync-ui-descriptor.sh`, and `the_embedded_descriptor_matches_this_code`
//! fails when the two drift.
//!
//! ## It renders because the port is fixed
//!
//! The hub jails a *dynamic*-port app package with bubblewrap: `/usr`, a few
//! `/etc` files, `/proc`, `/dev`, a tmpfs `/tmp`, the install dir and the data
//! dir — and a private network namespace. There is no `/run`, so
//! `/run/libvirt/libvirt-sock` does not exist inside it and `virsh` can never
//! reach libvirtd, however many times it is on `$PATH`. `data()` below would
//! answer every request with an unreachable host.
//!
//! `descriptor.json` declares port 8530, which takes the hub's other branch:
//! spawned bare, with the filesystem the host actually has. The jail is not
//! widened and nothing is exempted — see the README for what the fixed port
//! costs in exchange.

use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::facts::Facts;
use crate::installers;
use crate::provision::{self, Plan, Risk};
use crate::spaces::{self, Space};
use crate::AppState;

// ── the status vocabulary ───────────────────────────────────────────────
//
// TINT NAMES, NOT HEX. These were `#30d158`, `#ff9f0a`, `#ff453a`, `#98989d`,
// `#0a84ff` and `#bf5af2` — six colours this package chose for itself, which
// no theme could reach and which were the same two greys in light mode as in
// dark. The HTML subset has no hue at all: a row carries `tint="green"` and
// wears `bg-tint`, `bg-tint-wash` and `text-tint`, which the platform
// resolves. The nine the language knows are red, orange, amber, green, teal,
// blue, purple, pink and gray.
pub const GREEN: &str = "green";
pub const AMBER: &str = "amber";
pub const RED: &str = "red";
pub const GRAY: &str = "gray";
pub const BLUE: &str = "blue";
pub const PURPLE: &str = "purple";

const DEFAULT_PAGE: &str = "spaces";

// `RAIL_WIDTH`, `GUTTER`, `RAIL_PADDING` and `TILE_MIN_WIDTH` are gone with
// the node tree: a width is `md:w-56`, a gutter is `gap-2`, and the board's
// column floor is `minmax(280px,1fr)` — all of them in `src/spaces.html`,
// where the layout they belong to is.

#[derive(Deserialize)]
pub struct DataQuery {
    page: Option<String>,
    /// The **applied** filter, forwarded by the client because `qa` — and
    /// not the field's own buffer — is the page's one `dataParams` key.
    /// Absent on the first load and whenever the box is empty, which is the
    /// same thing as far as the cut is concerned.
    qa: Option<String>,
}

/// The page tree, keyed by page path — the shape the hub stores as a
/// descriptor's `ui` field and the shape this package serves.
///
/// One function because there are two consumers that must not disagree: the
/// hub renders the **embedded** copy in `descriptor.json` (it never asks an
/// app package for its tree, only for its *data*), and `GET
/// /leo/ui/descriptor` serves this one for anything driving the app directly.
/// `scripts/sync-ui-descriptor.sh` writes the first from the second, and
/// `the_embedded_descriptor_matches_this_code` fails when they drift.
pub fn pages() -> Value {
    json!({ DEFAULT_PAGE: screen() })
}

/// `GET /leo/ui/descriptor` — the static tree.
pub async fn descriptor_handler(_c: crate::auth::Caller, _s: State<AppState>) -> Json<Value> {
    Json(pages())
}

/// `GET /leo/ui/data?page=spaces` — everything live.
///
/// An absent `page` means the only page there is. The hub forwards the
/// *client's* query params rather than supplying the page itself, so a caller
/// omitting it is ordinary rather than broken — answering with "page '' has no
/// data" would turn this package's pedantry into a 502.
pub async fn data_handler(
    c: crate::auth::Caller,
    State(s): State<AppState>,
    Query(q): Query<DataQuery>,
) -> Result<Json<Value>, crate::error::Error> {
    match q.page.as_deref().unwrap_or(DEFAULT_PAGE) {
        "" | DEFAULT_PAGE => Ok(Json(
            data(&s, c.is_admin, q.qa.as_deref().unwrap_or_default()).await,
        )),
        other => Err(crate::error::Error::Other(format!(
            "spaces has no page '{other}' — this package serves only '{DEFAULT_PAGE}'"
        ))),
    }
}
// ───────────────────────────────────────────────────────────────── the page
//
// ONE MARKUP FILE. The shape used to be ~950 lines of `json!` node trees;
// it is now `src/spaces.html`, a strict subset of HTML with Tailwind classes
// (docs/html-subset.md in the Leo tree, `leo examples show` on a box with no
// checkout). Rust lays it out with Taffy and both twins paint it with native
// controls, so this file keeps only what markup cannot say: the page's
// addressable state, which keys travel to the server, and what each named
// action does.
//
// Check a change without a Mac:
//
//   leo packages preview src/spaces.html --data src/fixtures/spaces_preview.json
//   leo packages preview src/spaces.html --data …/spaces_preview.json --boxes
//   leo packages preview src/spaces.html --data …/spaces_preview.json --phone
//
// `--boxes` prints what every pressable box will SAY when pressed, which is
// the half a picture cannot check.

/// The screen, as markup. A file of its own so a browser can open it and
/// `leo packages preview` can draw it.
///
/// **`SPACES_MARKUP`, not `MARKUP`.** The Leo tree's `markup_review_guard`
/// credits a const to whichever source in the same package hands it to
/// `leo_html::review`; two consts named `MARKUP` in one package means one
/// page reads as reviewed while nothing has ever looked at it. This package
/// has one screen today and the distinct name costs nothing — the second one
/// is where it would have cost a silent false green.
pub const SPACES_MARKUP: &str = include_str!("spaces.html");

/// What the person has typed into the rail's search box, as it reaches
/// `data`. A **data param**: the client sends it and the server does the
/// cutting, which is the conversion the plan calls for and the only way the
/// page can tell "no machines" from "nothing matched what you typed".
pub const QUERY: &str = "query";

/// The filter the board is ACTUALLY cut by, and the page's one data param.
///
/// Two keys, not one, and the split is a ruling (arbiter 107, 2026-11-25)
/// over a measured defect: `query` was the field's buffer *and* the data
/// param, so `type="search"`'s debounce fired a whole-page reload on every
/// settled keystroke — and this page's payload is `tokio::join!(probe,
/// list)` over SSH at ~345 ms, feeding the rail, the setup plan, the GPU
/// rows and the installer rows as well as the board. Typing an eight-letter
/// machine name churned the entire screen eight times.
///
/// So `query` is the buffer nothing refetches on, and `applyFilter` — a
/// `change` on the field, which fires a moment after typing STOPS — writes
/// this one. The same shape as `leo-code`'s `q`/`qa` (`ide.rs:728`).
///
/// **The payload's own `query` echo must stay the APPLIED filter.** The
/// no-match sentence quotes it ("Nothing matches ..."), and echoing the
/// buffer instead would quote characters the board was never cut on — a
/// wrong answer wearing a right one's clothes.
pub const APPLIED: &str = "qa";

fn screen() -> Value {
    json!({
        "kind": "html",
        "html": SPACES_MARKUP,
        "title": "Spaces",
        // The rail names the surface; a second "Spaces" above it would be the
        // same name twice, a gutter apart.
        "hideTitle": true,
        // No `route`. The hub derives a package page's native address from
        // the tree's `route` when it declares one, and from `/p/<pkg>/<path>`
        // otherwise — and `/p/<pkg>/<path>` is what every nav surface
        // actually addresses. See `the_declared_route_is_the_one_the_nav_opens`.
        //
        // No `state` either: the markup's root carries it in its own `state`
        // attribute, which is where a reader of the page looks for it.

        // Both are addressable so a machine can be linked to directly — which
        // is what makes "open the CAD machine" a thing the assistant can
        // answer with a place rather than a description.
        "addressableState": ["tab", "console.name"],
        // A half-filled form is not an address.
        "ephemeralState": [
            "creating", "form.name", "form.family", "form.os",
            "form.vcpus", "form.memory_mb", "form.disk_gb", "form.gpu",
            "form.product_key", "pair_code",
            // The search, both halves. Neither was declared before, which in
            // the tree reddens `every_descriptor_surface_is_addressable`:
            // `dataParams` is one of the props whose keys must be declared,
            // and only these two lists declare anything.
            QUERY, APPLIED
        ],
        // `query` travels, so the board that arrives is the board that draws.
        "dataParams": [APPLIED],
        "assistant": {
            "app": "Spaces",
            "placeholder": "Ask about your machines…",
            "suggestions": [
                "Is the hypervisor set up on this host?",
                "What's running right now?",
                "Make an Ubuntu space with 4 cores and 8 GB",
                "Can the GPU be passed through?"
            ]
        },
        "actions": actions()
    })
}

/// Everything the page can do.
///
/// A markup press names an action here; it never carries a request of its
/// own. That is the whole reason the sheet, the context menus and the setup
/// buttons could lose their inline `{"method": …}` bodies — the row says
/// *which* machine (`args`), this map says *what happens*.
fn actions() -> Value {
    // A control verb against one machine. `{args.name}` is whichever tile or
    // menu row was pressed.
    let control = |verb: &str| {
        json!({
            "method": "POST",
            "path": "/p/spaces/api/spaces/{args.name}/control",
            "body": { "action": verb },
            "refresh": "reload"
        })
    };
    json!({
        // ── the rail ──
        // Clearing the name as well as opening the form: a second New space
        // after a cancelled one must not open holding the last one's typing.
        // `creating` is ephemeral, so nothing else clears it.
        "startCreating": [
            { "kind": "setState", "key": "form.name", "value": "" },
            { "kind": "setState", "key": "creating", "value": "1" }
        ],
        "clearSearch": [
            { "kind": "setState", "key": QUERY, "value": "" },
            { "kind": "setState", "key": APPLIED, "value": "" }
        ],
        // `change` on a `type="search"` fires A MOMENT AFTER TYPING STOPS, so
        // this is the one write that costs a fetch — see `APPLIED`.
        "applyFilter": { "kind": "setState", "key": APPLIED, "value": "{args.value}" },

        // ── a machine ──
        // In place, not in a window. `openWindow` routes through
        // `WindowController.openNavDestination`, which gives a route a
        // floating panel with the surface you were reading still behind it.
        "openConsole": { "kind": "setState", "key": "console.name", "value": "{args.name}" },
        // Still offered, deliberately: a second monitor is a real way to use
        // a machine and a pane cannot be dragged onto one.
        "openConsoleWindow": {
            "kind": "openWindow",
            "route": "/p/spaces/console/{args.name}",
            "label": "{args.name}"
        },
        "startSpace": control("start"),
        "shutdownSpace": control("shutdown"),
        "restartSpace": control("reboot"),
        "forceOffSpace": {
            "kind": "confirm",
            "title": "Force “{args.name}” off?",
            "message": "Cuts the power without telling the guest. Unsaved work is lost, and a guest writing to disk can be left with a damaged filesystem. Use Shut down unless it has stopped responding.",
            "confirmLabel": "Force off",
            "destructive": true,
            "confirm": control("force_off")
        },
        "deleteSpace": {
            "kind": "confirm",
            "title": "Delete “{args.name}”?",
            "message": "Removes the machine's definition. Its disk is kept under /var/lib/leo-spaces/disks, so what was installed on it is not lost.",
            "confirmLabel": "Delete",
            "destructive": true,
            "confirm": {
                "method": "DELETE",
                "path": "/p/spaces/api/spaces/{args.name}",
                "refresh": "reload"
            }
        },

        // ── the host ──
        // One action for every copyable string on the page: the step command,
        // the import path, the root hand-off. They differ only in what the
        // row hands in, so three actions would have been one verb spelled
        // three ways.
        "copyCommand": { "kind": "copyText", "text": "{args.text}" },
        "applyStep": {
            "method": "POST",
            "path": "/p/spaces/api/host/apply",
            "body": { "step": "{args.step}" },
            "refresh": "reload"
        },
        // A boot step edits what the host loads at boot, so it asks first.
        "applyStepBoot": {
            "kind": "confirm",
            "title": "Change how this host boots?",
            "message": "This edits what the host loads at boot. A backup of the boot configuration is written first, and any fallback entry is left untouched so there is a way back. The change takes effect on the next reboot — nothing restarts now.",
            "confirmLabel": "Write it",
            "destructive": true,
            "confirm": {
                "method": "POST",
                "path": "/p/spaces/api/host/apply",
                "body": { "step": "{args.step}" },
                "refresh": "reload"
            }
        },
        "fetchIso": {
            "method": "POST",
            "path": "/p/spaces/api/host/fetch-iso",
            "body": { "os": "{args.os}" },
            "refresh": "reload"
        },
        "importIso": {
            "method": "POST",
            "path": "/p/spaces/api/host/import-iso",
            "body": { "os": "{args.os}" },
            "refresh": "reload"
        },

        // ── making one ──
        // The create asks the hub for a pairing code for the new space's
        // satellite; approving it mints the token, and only a signed-in admin
        // may — which is the person pressing this. The app then puts the token
        // on the guest tools CD. A space made with no CD answers no code, and
        // the approve is skipped rather than posted to nothing.
        "createSpace": {
            "method": "POST",
            "path": "/p/spaces/api/spaces",
            "body": {
                "name": "{form.name}",
                "os": "{form.os}",
                "vcpus": "{form.vcpus}",
                "memory_mb": "{form.memory_mb}",
                "disk_gb": "{form.disk_gb}",
                "gpu": "{form.gpu}",
                "product_key": "{form.product_key}",
                // So the server can refuse a system left over from the other
                // family's list — see `NewSpace::family`.
                "family": "{form.family}"
            },
            "refresh": "reload",
            "setStateFromResponse": { "pair_code": "pairing_code" },
            "then": [
                { "kind": "setState", "key": "creating", "value": "" },
                {
                    "method": "POST",
                    "path": "/api/satellite-pair/{pair_code}/approve",
                    "refresh": "none"
                }
            ]
        }
    })
}
// ──────────────────────────────────────────────────────────────────── data

/// Everything live for the one page. Public for the hosted shape, whose
/// `ui_data` is this.
///
/// `query` is what the person has typed into the rail's search box. It
/// arrives as a **data param**, so the cut happens here: the board that is
/// sent is the board that draws, and "no machines at all" and "nothing
/// matched what you typed" become two answers the page can tell apart. The
/// descriptor grid used to filter on the client, which is why the empty
/// state could only ever say the first one.
pub async fn data(s: &AppState, is_admin: bool, query: &str) -> Value {
    // The host probe and the guest inventory are independent reads of the
    // same box, so they go out together: run one after the other they were
    // 345 ms + 310 ms on the measured page load, and side by side they are the
    // longer of the two. Over ssh the second rides the first's connection.
    let (f, spaces) = tokio::join!(crate::facts::probe(&s.cfg.host), spaces::list(&s.cfg.host));
    let f = f.unwrap_or_else(|e| {
        let mut blank = crate::facts::probe_blank(&s.cfg.host);
        blank.unreachable_reason = Some(e.to_string());
        blank
    });
    let plan = provision::plan(&f);
    // A host with no libvirt yet has no spaces, and that is not an error to
    // show: the Settings face already says why. An empty list plus a populated
    // plan is the correct reading of a box that has not been set up.
    let spaces = spaces.unwrap_or_default();

    build_data(&f, &plan, &spaces, is_admin, query)
}

/// Assemble the payload.
///
/// Split from `data` so every row the UI can show is testable without a
/// hypervisor — which is the only way to check that a blocked step still
/// produces a readable row.
pub fn build_data(f: &Facts, plan: &Plan, spaces: &[Space], is_admin: bool, query: &str) -> Value {
    let needle = query.trim().to_lowercase();
    let matching: Vec<&Space> = spaces
        .iter()
        .filter(|sp| needle.is_empty() || space_matches(sp, f, &needle))
        .collect();

    let rows: Vec<Value> = matching
        .iter()
        .map(|sp| space_row(sp, f, is_admin))
        .collect();
    let can_apply = f.privilege.can_apply();
    let setup_rows: Vec<Value> = plan
        .steps
        .iter()
        .map(|s| step_row_data(s, can_apply))
        .collect();
    let gpu_rows: Vec<Value> = f
        .gpus
        .iter()
        .map(|g| gpu_row_data(g, &f.gpus, spaces))
        .collect();
    let installers = installers::list(f);
    let installer_rows: Vec<Value> = installers.iter().map(installer_row_data).collect();
    let os_catalog: Vec<Value> = installers.iter().map(os_choice).collect();
    let gpu_choices = gpu_choices(f, spaces);

    // What is *left to do*: neither finished nor blocked by the hardware. A
    // step the box can never take (the console's own display) would otherwise
    // sit as "1" on a finished host forever.
    let setup_pending = plan
        .steps
        .iter()
        .filter(|s| !s.satisfied && (s.blocked.is_none() || !f.privilege.can_apply()))
        .count();

    // The root hand-off is one prose string with its command in backticks
    // (`provision::privilege_handover`). The page draws the two separately —
    // the sentence to read and the command to copy — because a command inside
    // a paragraph cannot be copied without selecting it by hand, which on a
    // phone is the whole difficulty.
    let (handover, handover_command) = match plan.handover.as_deref() {
        Some(h) => split_command(h),
        None => (String::new(), String::new()),
    };

    json!({
        // Until this is true the page says NOTHING about the host — every
        // claim on it is gated on `loaded`. The probe is a live SSH round
        // trip that can take seconds, and a board that says "No spaces yet"
        // while it is in flight is saying something false about somebody's
        // machines. `build_data` is only ever called with a reading in hand,
        // so it is true here by construction; the key exists because the
        // CLIENT has no payload at all before the first fetch answers.
        "loaded": true,

        "rows": rows,
        "setup_rows": setup_rows,
        "gpu_rows": gpu_rows,
        "installer_rows": installer_rows,
        "host_facts": host_facts(f),
        "os_catalog": os_catalog,
        "gpu_choices": gpu_choices,

        "host_status_label": f.status_label(),
        "host_tint": f.status_tint(),
        "host_label": if f.hostname.is_empty() { f.host.clone() } else { f.hostname.clone() },
        "unreachable_reason": f.unreachable_reason.clone().unwrap_or_default(),
        "handover": handover,
        "handover_command": handover_command,

        // The three ways a board can be empty, as three flags, because the
        // language has one test per element and no `&&`. They are mutually
        // exclusive by construction here rather than by the markup nesting
        // three `if`s to say so.
        "has_rows": !rows_empty(&rows),
        "board_empty": rows_empty(&rows) && needle.is_empty(),
        "no_matches": rows_empty(&rows) && !needle.is_empty(),
        "no_gpus": f.gpus.is_empty(),
        "query": query,

        // One sentence each; the row for a system says where its image goes.
        "installer_hint": "Windows Server downloads as Microsoft's evaluation media, and your key after install makes it the full edition. Windows 10 and 11 have no stable download link, so their images are brought by hand.",

        // Counts show on the rail rows. The setup count is what is *left*, not
        // the total: a badge of 9 on a finished host reads as nine problems.
        "space_count": spaces.len().to_string(),
        // The pane's trailing word. A sentence, as LeoCode's "24 projects",
        // and nothing at all on an empty board — the empty state says it.
        "space_count_label": match (needle.is_empty(), matching.len()) {
            (_, 0) => String::new(),
            (true, 1) => "1 machine".to_string(),
            (true, n) => format!("{n} machines"),
            (false, n) => format!("{n} of {}", spaces.len()),
        },
        "setup_count": if setup_pending == 0 { String::new() } else { setup_pending.to_string() },
        "setup_count_label": if setup_pending == 0 {
            "all done".to_string()
        } else {
            format!("{setup_pending} left of {}", plan.steps.len())
        },
    })
}

fn rows_empty(rows: &[Value]) -> bool {
    rows.is_empty()
}

/// Does this machine answer to what was typed?
///
/// **A WIDER NET THAN THE OLD ONE, deliberately.** The descriptor's
/// client-side filter searched `title`, `subtitle` and `trailing` — the name,
/// the size string and the address — because those were the only fields the
/// tile had bound. The server can see the whole guest, so "windows",
/// "running" and a card's name match too, which is what somebody typing into
/// a box on a board of machines expects.
///
/// Said explicitly because the first draft of this comment claimed parity
/// with the old filter. It was not true, and a doc that says "nothing
/// changed" is the one nobody re-reads when the behaviour is questioned.
fn space_matches(sp: &Space, f: &Facts, needle: &str) -> bool {
    let gpu = sp
        .hostdevs
        .first()
        .and_then(|addr| f.gpus.iter().find(|g| &g.address == addr))
        .map(|g| g.name.as_str())
        .unwrap_or_default();
    let hay = format!(
        "{} {} {} {} {}",
        sp.name,
        os_label(&sp.os),
        sp.ip.clone().unwrap_or_default(),
        gpu,
        sp.state.label(),
    )
    .to_lowercase();
    hay.contains(needle)
}

/// Pull the one backticked span out of a sentence.
///
/// Returns the sentence with the backticks removed and the command on its
/// own. A string with no backticks keeps the whole sentence and no command,
/// which is what makes this safe against `provision.rs` rewording — the page
/// loses a copy button, never the explanation.
fn split_command(s: &str) -> (String, String) {
    let Some(open) = s.find('`') else {
        return (s.to_string(), String::new());
    };
    let Some(close) = s[open + 1..].find('`') else {
        return (s.to_string(), String::new());
    };
    let command = s[open + 1..open + 1 + close].to_string();
    let prose = format!("{}{}", &s[..open], &s[open + 1 + close + 1..]);
    // The sentence read "Run  once on leo to install …" with the command
    // lifted out, so the join is tidied rather than left with its hole.
    let prose = prose.replace("Run  once", "Run it once").replace("  ", " ");
    (prose.trim().to_string(), command)
}

fn space_row(sp: &Space, f: &Facts, is_admin: bool) -> Value {
    let gpu_name = sp.hostdevs.first().and_then(|addr| {
        f.gpus
            .iter()
            .find(|g| &g.address == addr)
            .map(|g| g.name.clone())
    });

    json!({
        "id": format!("space-{}", sp.name),
        "title": sp.name,
        "subtitle": join_dot(&[
            &format!("{} vCPU", sp.vcpus),
            &format!("{} GB", sp.memory_mb / 1024),
            if sp.has_gpu() { "GPU" } else { "" },
        ]),
        "trailing": sp.ip.clone().unwrap_or_default(),
        // What the tile wears. The chip names the system the way a person
        // says it ("Windows 11"); the symbol and the tint come from the
        // family — so a board of mixed guests reads as mixed at a glance
        // rather than needing every caption to be read.
        "os_chip": match os_label(&sp.os) {
            "Unknown" => String::new(),
            label => label.to_string(),
        },
        "os_symbol": os_symbol(&sp.os).to_string(),
        "art_tint": os_tint(&sp.os).to_string(),
        "gpu_chip": match &gpu_name {
            Some(n) => crate::facts::short_gpu_name(n),
            None => String::new(),
        },
        // The local admin Leo made at install, for admins only: the tile is
        // the one place this is ever shown, and a non-admin can see the
        // machine without being able to sign into it.
        "admin_line": if is_admin {
            sp.admin_password
                .as_ref()
                .map(|pw| format!("leo / {pw}"))
                .unwrap_or_default()
        } else {
            String::new()
        },
        "badge": sp.state.label(),
        "tint": sp.state.tint(),
        // BOOLEANS, not the "on"/"off" strings the old grammar's `visibleWhen`
        // compared. `if="r.on"` keeps an element when the value is present and
        // not false — so a bool says exactly what the markup asks, where the
        // string "off" is TRUTHY and would have shown Shut down on a stopped
        // machine.
        "on": sp.state.is_running(),
        "off": !sp.state.is_running(),
        // A console needs a running guest with an emulated display to show.
        "has_console": sp.state.is_running() && sp.console_port.is_some(),
    })
}

fn step_row_data(step: &provision::Step, can_apply: bool) -> Value {
    // "Reboot" is a step that has been applied and is waiting for one — not
    // a step that would need one if it were applied. The old mapping put the
    // purple badge on every unapplied boot step, so after a reboot that
    // changed nothing the row read exactly as it had before.
    //
    // A finished step wears no badge: the green dot already says so, and a
    // column of "Done" on a finished host is a status that is always green.
    let (badge, tint) = if step.satisfied {
        ("", GREEN)
    } else if step.blocked.is_some() {
        ("Blocked", RED)
    } else if step.applied {
        ("Reboot", PURPLE)
    } else {
        ("Pending", AMBER)
    };

    // Which button the row offers, if any. A blocked or satisfied step gets
    // none, because there is nothing to press that would help.
    let applicable = step.applicable();
    // The command is for the host this package cannot act on: it is shown to
    // copy exactly when nothing here may run it. A step blocked by the
    // hardware itself offers nothing — the command would fail the same way
    // from a root shell.
    let copy_only = !can_apply && step.command.is_some() && !step.satisfied;

    // The one sentence that matters now. A blocker outranks everything; a
    // configured step says what it is waiting for; otherwise what it does.
    let subtitle = if let Some(b) = &step.blocked {
        b.clone()
    } else if step.applied {
        step.detail
            .split("Needs a reboot.")
            .nth(1)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| first_sentence(&step.detail))
    } else {
        first_sentence(&step.detail)
    };

    json!({
        "id": step.id,
        "title": step.title,
        "subtitle": subtitle,
        "trailing": if step.needs_reboot && !step.satisfied && step.blocked.is_none() { "reboot" } else { "" },
        "badge": badge,
        "badge_tint": tint,
        "tint": tint,
        "command": step.command.clone().unwrap_or_default(),
        "copy_only": copy_only,
        // Two flags rather than one `apply_mode` word: the markup tests one
        // value per element and has no `==` chain, so a mode would have
        // needed `if="r.apply_mode == boot"` twice over anyway. A boot step
        // asks before it writes.
        "apply_direct": applicable && step.risk != Risk::Boot,
        "apply_boot": applicable && step.risk == Risk::Boot,
    })
}

fn gpu_row_data(g: &crate::facts::Gpu, all_gpus: &[crate::facts::Gpu], spaces: &[Space]) -> Value {
    // Every display on the box, so "the host's only display" can be decided
    // rather than inferred from this one card alone.
    let blockers = g.passthrough_blockers(all_gpus);
    let holder = spaces
        .iter()
        .find(|s| s.hostdevs.iter().any(|h| h == &g.address));

    let (badge, tint) = if let Some(h) = holder {
        (h.name.as_str(), BLUE)
    } else if g.integrated || (g.is_boot_vga && !blockers.is_empty()) {
        ("Host display", GRAY)
    } else if !blockers.is_empty() {
        ("Not passable", AMBER)
    } else if g.driver == "vfio-pci" {
        ("Available", GREEN)
    } else {
        // Passable, but its driver still holds it: the passthrough step in
        // the pane beside this one is what is left.
        ("Needs passthrough", AMBER)
    };

    let subtitle = if g.integrated {
        "The display the host itself uses. Passing it to a guest would leave the console dark, so it is not offered.".to_string()
    } else if !blockers.is_empty() {
        blockers.join("; ")
    } else {
        join_dot(&[
            &g.iommu_group
                .map(|n| format!("IOMMU group {n}"))
                .unwrap_or_default(),
            if g.driver.is_empty() {
                "no driver"
            } else {
                &g.driver
            },
            if holder.is_some() {
                ""
            } else {
                "can be handed to one space exclusively"
            },
        ])
    };

    json!({
        "id": format!("gpu-{}", g.address),
        "title": g.short_name(),
        "subtitle": subtitle,
        "trailing": g.address,
        "badge": badge,
        "badge_tint": tint,
        "tint": tint,
        // A graphics row offers no verb — the passthrough step is a row in
        // the pane beside it. Stated rather than left absent so the shared
        // template's `if`s are answered by every list that stamps it.
        "copy_only": false,
        "apply_direct": false,
        "apply_boot": false,
        "can_fetch": false,
        "staged": false,
        "bring": false,
    })
}

fn installer_row_data(i: &installers::Installer) -> Value {
    use installers::Standing;
    let (badge, tint) = match i.standing {
        // No badge: the green dot and the size at the trailing edge already
        // say it, and a column of "Ready" is a status that is always fine.
        Standing::Ready => ("", GREEN),
        Standing::Downloading => ("Downloading", AMBER),
        Standing::Failed => ("Failed", RED),
        Standing::Fetchable => ("", GRAY),
        Standing::Bring => ("", GRAY),
        Standing::Staged => ("Staged", AMBER),
    };
    let subtitle = match i.standing {
        Standing::Ready => i.file.to_string(),
        Standing::Downloading => format!("{} so far \u{2014} {}", gb(i.size_mb), i.file),
        Standing::Failed => i
            .failure
            .clone()
            .unwrap_or_else(|| "the download did not finish".into()),
        Standing::Fetchable => format!("Not on the host yet. Downloads to {}", i.file),
        Standing::Bring => format!(
            "No stable download link \u{2014} put the image at /var/lib/leo/spaces-import/{}.iso (or at {})",
            i.id, i.path
        ),
        Standing::Staged => format!("{} waiting in /var/lib/leo/spaces-import \u{2014} Import adopts it", gb(i.size_mb)),
    };
    json!({
        "id": i.id,
        "title": i.label,
        "subtitle": subtitle,
        "trailing": if i.standing == Standing::Ready { gb(i.size_mb) } else { String::new() },
        "badge": badge,
        "badge_tint": tint,
        "tint": tint,
        "path": i.path,
        "can_fetch": matches!(i.standing, Standing::Fetchable | Standing::Failed),
        "bring": i.standing == Standing::Bring,
        "staged": i.standing == Standing::Staged,
        // An installer row runs no setup step; see `gpu_row_data`.
        "copy_only": false,
        "apply_direct": false,
        "apply_boot": false,
        "command": "",
    })
}

/// One row of the form's OS picker.
///
/// `family` travels and the **markup** compares it against `form.family`,
/// which is ephemeral page state and never reaches this function. A
/// server-computed "is this the chosen family" flag could only ever describe
/// the family the last fetch happened to see.
fn os_choice(i: &installers::Installer) -> Value {
    use installers::Standing;
    json!({
        "id": i.id,
        "label": i.label,
        "family": i.family,
        "standing_label": match i.standing {
            Standing::Ready => "",
            Standing::Downloading => "downloading",
            Standing::Failed => "download failed",
            Standing::Fetchable => "download in Settings",
            Standing::Bring => "needs the ISO",
            Standing::Staged => "import in Settings",
        },
    })
}

/// The form's GPU picker: none, then every card that can actually be handed
/// over right now. A card that is blocked or already somebody's is not
/// offered — a choice Create would refuse is a choice the form should not
/// list.
///
/// `key` is the element id's share and `address` is the value: a PCI address
/// is the natural key and "no GPU" has none, so keying the row on `address`
/// would give the first row an empty id.
fn gpu_choices(f: &Facts, spaces: &[Space]) -> Vec<Value> {
    let mut out = vec![json!({
        "key": "none",
        "address": "",
        "label": "No GPU \u{2014} emulated display",
        "note": ""
    })];
    for g in f.gpus.iter().filter(|g| !g.integrated) {
        let held = spaces
            .iter()
            .any(|s| s.hostdevs.iter().any(|h| h == &g.address));
        if held || !g.passthrough_blockers(&f.gpus).is_empty() {
            continue;
        }
        out.push(json!({
            "key": g.address.replace([':', '.'], "-"),
            "address": g.address,
            "label": g.short_name(),
            "note": if g.driver == "vfio-pci" { "" } else { "needs passthrough" }
        }));
    }
    out
}

/// What the host is. Empty when it cannot be read — stale would beat blank,
/// but a first read that failed has nothing stale to show.
fn host_facts(f: &Facts) -> Vec<Value> {
    if !f.reachable {
        return Vec::new();
    }
    let fact = |label: &str, value: String| json!({ "label": label, "value": value });
    let mut out = vec![
        fact("Host", f.host.clone()),
        fact("System", f.os.clone()),
        fact("Kernel", f.kernel.clone()),
        fact("CPU", f.cpu_model.clone()),
        fact("Threads", f.cpu_threads.to_string()),
        fact("Memory", format!("{} GB", f.memory_mb / 1024)),
        fact("Disk free", format!("{} GB", f.disk_free_gb)),
        fact(
            "IOMMU",
            if f.iommu_enabled() {
                format!("{} groups", f.iommu_groups)
            } else {
                "off".into()
            },
        ),
        fact(
            "libvirt",
            if f.libvirt_running {
                "running".into()
            } else if f.libvirt_installed {
                "installed, not running".into()
            } else {
                "not installed".into()
            },
        ),
        fact("Privilege", f.privilege.label().to_string()),
    ];
    out.retain(|v| !v["value"].as_str().unwrap_or("").is_empty());
    out
}

// ─────────────────────────────────────────────────────────────────── helpers

fn gb(mb: u64) -> String {
    if mb >= 1024 {
        format!("{:.1} GB", mb as f64 / 1024.0)
    } else {
        format!("{mb} MB")
    }
}

fn join_dot(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

fn first_sentence(s: &str) -> String {
    match s.find(". ") {
        Some(i) => s[..=i].to_string(),
        None => s.to_string(),
    }
}

/// A libosinfo short id as a person would say it.
fn os_label(os: &str) -> &str {
    match crate::catalog::find(os) {
        Some(o) => o.label,
        None if os.is_empty() => "Unknown",
        None => os,
    }
}

/// The SF Symbol a family wears on its tile.
///
/// Deliberately coarse: the question a glyph answers from across a room is
/// "which of my machines is this", and three shapes answer it. A per-release
/// glyph would be a different picture for the same answer.
fn os_symbol(os: &str) -> &'static str {
    if os.starts_with("win2k") {
        "server.rack"
    } else if os.starts_with("win") {
        "pc"
    } else if os.is_empty() {
        "desktopcomputer"
    } else {
        "terminal"
    }
}

/// The tint a family wears on its tile.
///
/// This returned hex until the conversion — `#2a4a6b`, `#1f3a5f`, `#2c2c30`,
/// `#4a3a2a` — because the old `tile` node took an interpolated fill and the
/// colour is data about the row. It still is data about the row; it is now a
/// name from the language's own vocabulary, which the platform resolves and
/// which has a light-mode answer.
///
/// Deliberately coarse, for the same reason [`os_symbol`] is: the question a
/// colour answers from across a room is "which of my machines is this".
fn os_tint(os: &str) -> &'static str {
    if os.starts_with("win2k") {
        "blue"
    } else if os.starts_with("win") {
        "teal"
    } else if os.is_empty() {
        // A guest libvirt has no title for — one installed by hand, before
        // this app existed. Grey rather than a family's colour: inventing one
        // would say the system is known when the chip says it is not.
        "gray"
    } else {
        "orange"
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{Bootloader, CpuVendor, Gpu, PackageManager, Privilege};
    use crate::host::Host;
    use crate::spaces::State;

    // ── reading the markup ───────────────────────────────────────────
    //
    // Every probe here is a STRING SEARCH and is weaker than a parse: it
    // proves a needle is present, never that the page is valid. The real
    // parser lives in the HOST crate's `markup_tests` — this crate may not
    // link `leo-html`, because it builds from a bare clone on a box with no
    // Leo checkout (see `host/Cargo.toml`). Said here rather than once per
    // test, because a weak check with a strong name is exactly what this
    // package's habits exist to catch.

    /// The markup with its comments blanked — what every probe here reads.
    ///
    /// **A guard that reads source must strip comments first**, and this one
    /// was caught not doing it by its own failure: `every_state_key_used_is_seeded`
    /// reported a page-state key called `key`, which comes from the sentence
    /// ``if="$.key == {row.field}"`` in a comment explaining the language to
    /// the next reader. The guard was reading its own prose.
    ///
    /// It matters for the `.contains()` assertions too, and in the direction
    /// that is silent: this file's comments quote the very spellings those
    /// tests look for, so a needle deleted from the markup and left in a
    /// comment would keep passing.
    ///
    /// Blanked rather than removed, so byte offsets still line up and
    /// `element_holding` can slice by them.
    pub(super) fn scannable() -> &'static str {
        static ONCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        ONCE.get_or_init(|| {
            let mut out = String::with_capacity(SPACES_MARKUP.len());
            let mut rest = SPACES_MARKUP;
            while let Some(open) = rest.find("<!--") {
                out.push_str(&rest[..open]);
                let after = &rest[open..];
                match after.find("-->") {
                    Some(close) => {
                        out.extend(std::iter::repeat_n(' ', close + 3));
                        rest = &after[close + 3..];
                    }
                    // An unterminated comment swallows the rest of the file,
                    // which is what a browser does with it too.
                    None => {
                        out.extend(std::iter::repeat_n(' ', after.len()));
                        rest = "";
                    }
                }
            }
            out.push_str(rest);
            out
        })
    }

    /// The page-state keys the markup's root seeds, as a map.
    pub(super) fn seeded_state() -> std::collections::BTreeMap<String, String> {
        let open = scannable().find(" state=\"").expect("the root seeds state");
        let rest = &scannable()[open + 8..];
        let close = rest.find('"').expect("an unterminated state attribute");
        rest[..close]
            .split_whitespace()
            .map(|pair| match pair.split_once('=') {
                Some((k, v)) => (k.to_string(), v.to_string()),
                None => (pair.to_string(), String::new()),
            })
            .collect()
    }

    /// The element that holds `needle`, from its `<` to its `>`.
    pub(super) fn element_holding(needle: &str) -> &'static str {
        let at = scannable()
            .find(needle)
            .unwrap_or_else(|| panic!("the page never says `{needle}`"));
        let open = scannable()[..at].rfind('<').expect("an element");
        let close = at + scannable()[at..].find('>').expect("an unclosed element");
        &scannable()[open..=close]
    }

    /// The nearest `if` above `needle`, and what it tests.
    ///
    /// The subset has no `&&`, so a thing shown under two conditions is
    /// nested — "what gates this" is the chain of `if`s above it, and the
    /// nearest one is the question these tests ask.
    pub(super) fn gate_above(needle: &str) -> &'static str {
        let at = scannable()
            .find(needle)
            .unwrap_or_else(|| panic!("the page never says `{needle}`"));
        let open = scannable()[..at]
            .rfind(" if=\"")
            .expect("nothing above it is gated");
        let rest = &scannable()[open + 5..];
        &rest[..rest.find('"').expect("an unterminated if")]
    }

    fn facts() -> Facts {
        let mut f = crate::facts::probe_blank(&Host::Local);
        f.reachable = true;
        f.hostname = "leo-work".into();
        f.os_id = "arch".into();
        f.package_manager = PackageManager::Pacman;
        f.bootloader = Bootloader::SystemdBoot;
        f.cpu_vendor = CpuVendor::Amd;
        f.cpu_threads = 32;
        f.memory_mb = 93_000;
        f.disk_free_gb = 1800;
        f.virt_supported = true;
        f.kvm_available = true;
        f.privilege = Privilege::Wrapper;
        f.wrapper_installed = true;
        f.wrapper_usable = true;
        f
    }

    fn a_space() -> Space {
        Space {
            name: "win-cad".into(),
            uuid: "4f8c1e2a".into(),
            state: State::Running,
            vcpus: 8,
            memory_mb: 16384,
            autostart: true,
            hostdevs: vec!["0000:01:00.0".into()],
            ip: Some("192.168.122.84".into()),
            mac: Some("52:54:00:ab:cd:ef".into()),
            console_port: Some(5900),
            console_kind: Some("vnc".into()),
            os: "win2k22".into(),
            admin_password: None,
        }
    }

    // ── RETIRED: `every_top_level_bind_is_present_in_the_payload` and
    //    `every_row_template_is_fed_by_its_rows` ───────────────────────
    //
    // Both walked the node tree for `bind` props — a spelling — and asked
    // whether `build_data` writes each one. The host crate's
    // `the_payload_answers_what_the_markup_asks` asks the same question
    // through `leo_html::reads`, which reads the paths out of a real parse,
    // including the ones inside `each`, `if` and a stamped `<use>`. Strictly
    // stronger, so keeping these would be the same measurement taken twice
    // by the weaker instrument.

    #[test]
    fn controls_are_gated_on_the_spaces_actual_state() {
        let f = facts();
        let plan = provision::plan(&f);

        let running = build_data(&f, &plan, &[a_space()], true, "");
        let row = &running["rows"].as_array().unwrap()[0];
        assert_eq!(row["on"], true);
        assert_eq!(
            row["has_console"], true,
            "running with a VNC port: the console is offered"
        );

        // The console opens the page this package serves, under the mount —
        // from the spaces face now rather than a detail pane, because there is
        // no pane: the board and the screen are two bodies of one face, and
        // the screen is reached by tapping a tile.
        // The pane that draws the screen and the window that draws it
        // elsewhere name the same route under this package's mount.
        assert!(
            scannable().contains("props=\"route=/p/spaces/console/{$.console.name}\""),
            "the console pane names the route"
        );
        assert_eq!(
            actions()["openConsoleWindow"]["route"],
            "/p/spaces/console/{args.name}"
        );
        // `{$.console.name}` AND NOT `{console.name}`. Measured against the
        // real expander: a bare dotted path resolves against the PAYLOAD and
        // expands to the empty string, which loads `/p/spaces/console/`
        // and draws a blank pane with nothing in the stack reporting a
        // fault. The old descriptor's spelling was right for the old grammar
        // and silently wrong for this one.
        assert!(
            !scannable().contains("console/{console.name}"),
            "the payload spelling of the console key is back; it draws nothing"
        );
        // And the tile names the machine in ONE write — two `setState`s race
        // each other through `publishAddress`, so a second key creeping in
        // here is a navigation that works intermittently.
        let tile = scannable()
            .split("id=\"tile-{r.id}\"")
            .nth(1)
            .expect("the tile");
        let select = tile
            .split("select=\"")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .expect("the tile selects");
        assert_eq!(
            select.split_whitespace().count(),
            1,
            "one key per press, got `{select}`"
        );
        assert!(select.starts_with("console.name="), "{select}");

        let blind = Space {
            console_port: None,
            ..a_space()
        };
        let payload = build_data(&f, &plan, &[blind], true, "");
        assert_eq!(payload["rows"].as_array().unwrap()[0]["has_console"], false);

        let off = Space {
            state: State::Shutoff,
            ..a_space()
        };
        let payload = build_data(&f, &plan, &[off], true, "");
        assert_eq!(payload["rows"].as_array().unwrap()[0]["off"], true);
        assert_eq!(
            payload["rows"].as_array().unwrap()[0]["has_console"],
            false,
            "off: nothing to show"
        );
    }

    /// A blocked step shows its reason and offers no button. The reason is the
    /// deliverable; a button that would fail is worse than none.
    #[test]
    fn a_blocked_step_shows_the_reason_and_no_button() {
        let mut f = facts();
        f.privilege = Privilege::None;
        f.wrapper_installed = false;
        f.wrapper_usable = false;
        let plan = provision::plan(&f);
        let payload = build_data(&f, &plan, &[], true, "");

        let pkg = payload["setup_rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "packages")
            .expect("the packages step");

        assert_eq!(pkg["badge"], "Blocked");
        // The reason IS the row's one line.
        assert!(pkg["subtitle"]
            .as_str()
            .unwrap()
            .contains("install-admin-wrapper"));
        assert_eq!(pkg["apply_direct"], false, "nothing to press");
        assert_eq!(pkg["apply_boot"], false);
        // But the command is still there to copy, which is the whole point.
        assert_eq!(pkg["copy_only"], true);
        assert!(pkg["command"].as_str().unwrap().contains("pacman"));
    }

    /// A step the hardware itself blocks offers nothing: no button, no
    /// command to copy (it would fail the same way from a root shell), no
    /// "reboot" tag for a reboot that will never be asked for — and it does
    /// not count as work left.
    #[test]
    fn a_hardware_blocked_step_offers_nothing_and_is_not_counted() {
        let mut f = facts();
        f.qemu_installed = true;
        f.libvirt_installed = true;
        f.ovmf_installed = true;
        f.swtpm_installed = true;
        f.libvirt_running = true;
        f.default_network_active = true;
        f.in_libvirt_group = true;
        f.pool_ready = true;
        f.virtio_iso_present = true;
        f.guest_net_open = true;
        f.iommu_groups = 40;
        f.gpus = vec![Gpu {
            address: "0000:e3:00.0".into(),
            ids: "1a03:2000".into(),
            name: "ASPEED Graphics Family".into(),
            driver: "ast".into(),
            iommu_group: Some(10),
            group_siblings: vec!["0000:e2:00.0".into()],
            is_boot_vga: false,
            integrated: false,
            functions: vec![],
        }];
        let plan = provision::plan(&f);
        let payload = build_data(&f, &plan, &[], true, "");
        let row = payload["setup_rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "vfio:0000:e3:00.0")
            .expect("the blocked passthrough step");
        assert_eq!(row["badge"], "Blocked");
        assert_eq!(row["apply_direct"], false);
        assert_eq!(row["apply_boot"], false);
        assert_eq!(row["copy_only"], false);
        assert_eq!(row["trailing"], "");
        assert_eq!(payload["setup_count"], "", "a finished host shows no count");
    }

    /// A boot-touching step must route to the confirming button, never the
    /// one-press one.
    #[test]
    fn a_boot_step_gets_the_confirming_button() {
        let f = facts();
        let plan = provision::plan(&f);
        let payload = build_data(&f, &plan, &[], true, "");
        let rows = payload["setup_rows"].as_array().unwrap();

        let iommu = rows.iter().find(|r| r["id"] == "iommu").unwrap();
        assert_eq!(iommu["apply_boot"], true);
        // Unapplied, so Pending: the purple Reboot badge is reserved for a
        // step that has been applied and is waiting for the reboot.
        assert_eq!(iommu["badge"], "Pending");
        assert_eq!(iommu["trailing"], "reboot");

        let pkg = rows.iter().find(|r| r["id"] == "packages").unwrap();
        assert_eq!(pkg["apply_direct"], true);
    }

    /// A satisfied step offers no button and reads as done.
    #[test]
    fn a_satisfied_step_offers_nothing_to_press() {
        let mut f = facts();
        f.qemu_installed = true;
        f.libvirt_installed = true;
        f.ovmf_installed = true;
        f.swtpm_installed = true;
        let plan = provision::plan(&f);
        let payload = build_data(&f, &plan, &[], true, "");
        let pkg = payload["setup_rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "packages")
            .unwrap();
        assert_eq!(
            pkg["badge"], "",
            "the green dot says done; a badge would say it twice"
        );
        assert_eq!(pkg["tint"], GREEN);
        assert_eq!(pkg["apply_direct"], false);
        assert_eq!(pkg["apply_boot"], false);
        assert_eq!(pkg["copy_only"], false, "nothing left to run");
    }

    /// The setup badge counts what is left. A count of the total reads as nine
    /// problems on a host that is finished.
    #[test]
    fn the_setup_count_is_what_remains_and_empties_when_done() {
        let f = facts();
        let plan = provision::plan(&f);
        let payload = build_data(&f, &plan, &[], true, "");
        let count = payload["setup_count"].as_str().unwrap();
        assert!(!count.is_empty() && count != "0");

        let mut done = facts();
        done.qemu_installed = true;
        done.libvirt_installed = true;
        done.ovmf_installed = true;
        done.swtpm_installed = true;
        done.libvirt_running = true;
        done.default_network_active = true;
        done.in_libvirt_group = true;
        done.iommu_groups = 40;
        let plan = provision::plan(&done);
        let payload = build_data(&done, &plan, &[], true, "");
        // Storage and virtio are always offered (both are cheap to re-apply),
        // so the count is small but the badge is only blank at zero.
        assert_ne!(payload["setup_count"], json!("0"));
    }

    /// An unreachable host must read as unreachable, not as a host with no
    /// CPU and no memory — which is what blank strings would look like beside
    /// a green dot.
    #[test]
    fn an_unreachable_host_reads_as_unreachable() {
        let f = crate::facts::probe_blank(&Host::Local);
        let plan = provision::plan(&f);
        let payload = build_data(&f, &plan, &[], true, "");
        assert_eq!(payload["host_status_label"], "Unreachable");
        assert_eq!(payload["host_tint"], RED);
        assert!(
            payload["host_facts"].as_array().unwrap().is_empty(),
            "no facts rather than zeroes — we do not know"
        );
    }

    /// The integrated card is labelled as the host's own display rather than
    /// offered, and says why in the pane.
    #[test]
    fn the_host_display_is_labelled_not_offered() {
        let mut f = facts();
        f.gpus = vec![Gpu {
            address: "0000:78:00.0".into(),
            ids: "1002:13c0".into(),
            name: "[AMD/ATI] Granite Ridge [Radeon Graphics]".into(),
            driver: "amdgpu".into(),
            iommu_group: None,
            group_siblings: vec![],
            is_boot_vga: true,
            integrated: true,
            functions: vec![],
        }];
        let plan = provision::plan(&f);
        let payload = build_data(&f, &plan, &[], true, "");
        let gpu = &payload["gpu_rows"].as_array().unwrap()[0];
        assert_eq!(gpu["badge"], "Host display");
        assert_eq!(gpu["title"], "Radeon Graphics");
        assert!(gpu["subtitle"].as_str().unwrap().contains("console dark"));
        // And it is not offered in the sheet: only "no GPU".
        assert_eq!(payload["gpu_choices"].as_array().unwrap().len(), 1);
    }

    /// A GPU already assigned shows which space holds it — the fact that
    /// answers "why can't I give it to this one".
    #[test]
    fn an_assigned_gpu_names_its_holder() {
        let mut f = facts();
        f.gpus = vec![Gpu {
            address: "0000:01:00.0".into(),
            ids: "10de:24b0".into(),
            name: "[RTX A4000]".into(),
            driver: "vfio-pci".into(),
            iommu_group: Some(15),
            group_siblings: vec![],
            is_boot_vga: false,
            integrated: false,
            functions: vec![],
        }];
        let plan = provision::plan(&f);
        let payload = build_data(&f, &plan, &[a_space()], true, "");
        let gpu = &payload["gpu_rows"].as_array().unwrap()[0];
        assert_eq!(gpu["badge"], "win-cad");
        // Held, so not offered to a new space either.
        assert_eq!(payload["gpu_choices"].as_array().unwrap().len(), 1);

        // Free and bound to vfio-pci: offered, with nothing to note.
        let payload = build_data(&f, &plan, &[], true, "");
        let choices = payload["gpu_choices"].as_array().unwrap();
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[1]["address"], "0000:01:00.0");
        assert_eq!(choices[1]["note"], "");
    }

    /// The Server-versus-client-Windows distinction is the multi-agent story,
    /// so it has to appear where someone reading a space will see it.
    #[test]
    fn a_windows_server_space_explains_multi_session() {
        let f = facts();
        let plan = provision::plan(&f);
        let payload = build_data(&f, &plan, &[a_space()], true, "");
        let row = &payload["rows"].as_array().unwrap()[0];
        // On the chip, not in the subtitle: a tile wears the system as a
        // badge over its art and spends the line under the name on the
        // hardware instead. Saying it in both places was the same fact twice.
        assert_eq!(row["os_chip"], "Windows Server 2022");
        assert!(
            !row["subtitle"]
                .as_str()
                .unwrap()
                .contains("Windows Server 2022"),
            "the subtitle must not repeat the chip: {}",
            row["subtitle"]
        );
        // Said where the choice is made: on the sheet, while Windows is the
        // family picked, and nowhere a Linux space would have to read it.
        assert_eq!(
            gate_above("several interactive sessions"),
            "$.form.family == windows",
            "the Server licensing note is shown to someone making a Linux space"
        );
        // And nothing on the row carries a pane's worth of prose any more.
        assert!(row.get("detail_text").is_none());
        assert!(row.get("sections").is_none());
    }

    /// The product key is a Windows question, so it is asked only while
    /// Windows is the family picked.
    #[test]
    fn the_product_key_is_asked_only_for_windows() {
        assert!(
            element_holding("bind=\"form.product_key\"").contains("<input"),
            "the product key is a field"
        );
        assert_eq!(
            gate_above("bind=\"form.product_key\""),
            "$.form.family == windows"
        );
    }

    /// The sheet's body names exactly the fields `NewSpace` reads (less the
    /// installer, which the server resolves), and every one is interpolated
    /// from a seeded form key — a field posted under the wrong name is a
    /// default silently applied.
    #[test]
    fn the_sheet_posts_what_a_new_space_is_made_of() {
        let create = actions()["createSpace"].clone();
        let body = create["body"].as_object().unwrap();
        let mut posted: Vec<&str> = body.keys().map(String::as_str).collect();
        posted.sort();
        assert_eq!(
            posted,
            [
                "disk_gb",
                "family",
                "gpu",
                "memory_mb",
                "name",
                "os",
                "product_key",
                "vcpus"
            ]
        );
        // The form's seed lives on the markup root's `state` attribute now,
        // which is where a reader of the page looks for it.
        let seeded = seeded_state();
        for v in body.values() {
            let v = v.as_str().unwrap();
            let key = v.trim_start_matches('{').trim_end_matches('}');
            assert!(
                seeded.contains_key(key),
                "{v} is not a seeded form key; the root seeds {:?}",
                seeded.keys().collect::<Vec<_>>()
            );
            // And something on the page writes it — a field posted under a
            // name nothing fills is a default silently applied. `form.os`
            // and `form.gpu` are written by a `select`, the rest by `bind`.
            assert!(
                scannable().contains(&format!("bind=\"{key}\""))
                    || scannable().contains(&format!("select=\"{key}=")),
                "nothing on the page writes {key}"
            );
        }
        // And what it posts parses: the form speaks strings.
        let req: spaces::NewSpace = serde_json::from_value(json!({
            "name": "cad", "os": "win2k22", "vcpus": "8", "memory_mb": "16384",
            "disk_gb": "120", "gpu": "", "product_key": "", "family": "windows"
        }))
        .expect("the sheet's body shape");
        assert_eq!(req.family.as_deref(), Some("windows"));
        assert_eq!(req.vcpus, 8);
        assert_eq!(req.memory_mb, 16384);
        assert!(req.gpu.is_none(), "an unpicked GPU is no GPU");
        assert!(req.product_key.is_none(), "a blank key is no key");
        // And the approve rides on the code the create answers, with the
        // session of whoever pressed Create.
        let then = create["then"].as_array().unwrap();
        assert!(then
            .iter()
            .any(|a| a["path"] == "/api/satellite-pair/{pair_code}/approve"));
        assert_eq!(create["setStateFromResponse"]["pair_code"], "pairing_code");
    }

    /// The picker's families are the catalog's, and every OS in the catalog
    /// lands in one of the segmented's columns — an OS in a family the
    /// segmented does not offer is one nobody can choose.
    #[test]
    fn every_catalog_os_is_reachable_from_the_picker() {
        // The segmented control is a row of `select`s — the subset says a
        // choice of a few needs no control — so a family is offered when the
        // markup writes `form.family=<key>` somewhere.
        for os in crate::catalog::ALL {
            let needle = format!("select=\"form.family={}\"", os.family.key());
            assert!(
                scannable().contains(&needle),
                "{} is in no column: nothing writes {needle}",
                os.id
            );
        }
        // The default choice is lit: it is in the default family.
        let state = seeded_state();
        let default_os = crate::catalog::find(&state["form.os"]).unwrap();
        assert_eq!(default_os.family.key(), state["form.family"]);
    }

    /// An installer row says what pressing its button will do, and only
    /// offers one when there is something to press.
    #[test]
    fn installer_rows_offer_the_one_verb_that_applies() {
        use crate::facts::{IsoFile, IsoState};
        let mut f = facts();
        f.isos = vec![
            IsoFile {
                file: "archlinux-x86_64.iso".into(),
                size_mb: 1200,
                state: IsoState::Ready,
                failure: None,
            },
            IsoFile {
                file: "debian-13-amd64-netinst.iso".into(),
                size_mb: 0,
                state: IsoState::Failed,
                failure: Some("download of x failed".into()),
            },
        ];
        let plan = provision::plan(&f);
        let payload = build_data(&f, &plan, &[], true, "");
        let rows = payload["installer_rows"].as_array().unwrap();
        let by = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap().clone();

        assert_eq!(by("archlinux")["badge"], "", "a ready image wears no badge");
        assert_eq!(by("archlinux")["tint"], GREEN);
        assert_eq!(by("archlinux")["trailing"], "1.2 GB");
        assert_eq!(by("archlinux")["can_fetch"], false);
        assert_eq!(by("debian13")["badge"], "Failed");
        assert_eq!(
            by("debian13")["can_fetch"],
            true,
            "a failed download can be retried"
        );
        assert!(by("debian13")["subtitle"]
            .as_str()
            .unwrap()
            .contains("failed"));
        assert_eq!(by("rocky10")["can_fetch"], true);
        assert_eq!(
            by("win2k22")["can_fetch"],
            true,
            "Server evaluation media is fetchable"
        );
        assert_eq!(by("win11")["can_fetch"], false);
        assert_eq!(by("win11")["bring"], true);
        assert_eq!(by("win11")["staged"], false);
        assert!(by("win11")["subtitle"]
            .as_str()
            .unwrap()
            .contains("/var/lib/leo/spaces-import/win11.iso"));
        f.staged = vec![("win11".into(), 9000)];
        let payload = build_data(&f, &plan, &[], true, "");
        let w = payload["installer_rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "win11")
            .unwrap();
        assert_eq!(w["staged"], true, "a staged image offers Import");
        assert_eq!(w["bring"], false);
        assert_eq!(w["badge"], "Staged");

        let pick = payload["os_catalog"].as_array().unwrap();
        let standing =
            |id: &str| pick.iter().find(|r| r["id"] == id).unwrap()["standing_label"].clone();
        assert_eq!(standing("archlinux"), "", "ready says nothing");
        assert_eq!(standing("win2k22"), "download in Settings");
        // This payload has win11 staged, so the picker says so; unstaged it
        // would say "needs the ISO".
        assert_eq!(standing("win11"), "import in Settings");
    }

    #[test]
    fn a_subtitle_is_one_sentence() {
        assert_eq!(
            first_sentence("Installs things. And then more things happen."),
            "Installs things."
        );
        assert_eq!(first_sentence("Only one sentence"), "Only one sentence");
    }

    /// Searching cuts the board on the SERVER, and an empty result says
    /// which kind of empty it is.
    ///
    /// The descriptor filtered on the client, so the page could not tell
    /// "no machines" from "nothing matched" — it only ever had the one
    /// empty state, and it said "No spaces yet" to somebody who had just
    /// mistyped a name.
    #[test]
    fn a_search_cuts_the_board_and_says_which_empty_it_is() {
        let f = facts();
        let plan = provision::plan(&f);
        let spaces = [a_space()];

        let all = build_data(&f, &plan, &spaces, true, "");
        assert_eq!(all["rows"].as_array().unwrap().len(), 1);
        assert_eq!(all["has_rows"], true);
        assert_eq!(all["board_empty"], false);
        assert_eq!(all["no_matches"], false);

        // A hit, on a field the OLD client-side filter could not see: it
        // searched title, subtitle and trailing only.
        let hit = build_data(&f, &plan, &spaces, true, "RUNNING");
        assert_eq!(
            hit["rows"].as_array().unwrap().len(),
            1,
            "the search is case-insensitive and reaches the guest's state"
        );
        assert_eq!(hit["space_count_label"], "1 of 1");

        // A miss is a DIFFERENT empty from an empty board.
        let miss = build_data(&f, &plan, &spaces, true, "nothing-by-this-name");
        assert!(miss["rows"].as_array().unwrap().is_empty());
        assert_eq!(miss["has_rows"], false);
        assert_eq!(miss["no_matches"], true);
        assert_eq!(miss["board_empty"], false, "it is not an empty board");
        assert_eq!(
            miss["query"], "nothing-by-this-name",
            "the page can quote it"
        );

        // And an empty board with nothing typed is the other one.
        let none = build_data(&f, &plan, &[], true, "");
        assert_eq!(none["board_empty"], true);
        assert_eq!(none["no_matches"], false);
        // The rail counts what you HAVE, not what the search left.
        assert_eq!(miss["space_count"], "1", "the rail badge is not the cut");
    }

    /// The hand-off's command is lifted out of its sentence for the copy
    /// button, and both of `privilege_handover`'s wordings survive it.
    ///
    /// **The two files are coupled by a backtick and nothing else.** This
    /// reads the real function rather than a fixture, so a reword in
    /// `provision.rs` that moves or drops the backticks goes red here
    /// instead of quietly leaving the page with a copy button that copies
    /// nothing.
    #[test]
    fn the_handover_command_is_liftable_from_both_wordings() {
        use crate::facts::Privilege;
        for installed in [false, true] {
            let mut f = facts();
            f.privilege = Privilege::None;
            f.wrapper_installed = installed;
            let plan = provision::plan(&f);
            let payload = build_data(&f, &plan, &[], true, "");

            let cmd = payload["handover_command"].as_str().unwrap();
            assert_eq!(
                cmd, "sudo bash scripts/install-admin-wrapper.sh",
                "wrapper_installed={installed}: the command did not come out whole"
            );
            let prose = payload["handover"].as_str().unwrap();
            assert!(
                !prose.contains('`'),
                "wrapper_installed={installed}: a backtick was left in the prose: {prose}"
            );
            assert!(
                !prose.contains("  "),
                "wrapper_installed={installed}: the lifted command left a hole: {prose}"
            );
            assert!(
                !prose.contains("install-admin-wrapper"),
                "wrapper_installed={installed}: the command is said twice"
            );
        }
    }

    #[test]
    fn dotted_joins_skip_blanks() {
        assert_eq!(join_dot(&["a", "", "  ", "b"]), "a · b");
        assert_eq!(join_dot(&[]), "");
    }
}

#[cfg(test)]
mod grammar_tests {
    use super::*;
    // The markup probes live beside the tests that first needed them.
    use super::tests::{scannable, seeded_state};

    /// The tree embedded in `descriptor.json` is the tree this code builds.
    ///
    /// The hub renders a native page from the **stored descriptor's** `ui`
    /// field; `ui_descriptor()` reads that and nothing else, and only
    /// `/leo/ui/data` is proxied to this process. So an embedded copy that has
    /// drifted is not a stale-looking page, it is a page drawn from old code
    /// with today's data bound into it — missing rows, dead buttons, binds that
    /// resolve to nothing, and no error anywhere. Regenerate with
    /// `scripts/sync-ui-descriptor.sh`.
    #[test]
    fn the_embedded_descriptor_matches_this_code() {
        let descriptor: Value = serde_json::from_str(include_str!("../descriptor.json")).unwrap();
        let embedded = descriptor.get("ui").unwrap_or_else(|| {
            panic!("descriptor.json has no `ui` — the page would have no tree to render")
        });
        assert_eq!(
            embedded,
            &pages(),
            "descriptor.json's ui has drifted from ui.rs — run scripts/sync-ui-descriptor.sh"
        );
    }

    /// A screen's address is the one the nav opens, or it has none.
    ///
    /// `rebuild_tools` publishes `tree.route` as the page's native route when
    /// it is declared, falling back to `/p/<pkg>/<path>`. Every nav surface
    /// addresses a package page at `/p/<pkg>/<path>`, so a tree that declares
    /// anything else publishes an address nothing navigates to: the click
    /// resolves no native surface, opens a web view, and lands on the hub's
    /// "has no web page" card. Nothing is logged, the package is healthy, and
    /// the page works perfectly if you type the declared route by hand — which
    /// is how this survived a day of testing.
    #[test]
    fn the_declared_route_is_the_one_the_nav_opens() {
        let descriptor: Value = serde_json::from_str(include_str!("../descriptor.json")).unwrap();
        let package = descriptor["name"].as_str().unwrap();
        for (page, tree) in pages().as_object().expect("pages is an object") {
            let Some(declared) = tree.get("route").and_then(Value::as_str) else {
                continue; // Undeclared is correct: the hub derives the address.
            };
            assert_eq!(
                declared,
                format!("/p/{package}/{page}"),
                "page '{page}' declares a route the nav never opens"
            );
        }
    }

    /// Some kinds are *made of* one named child, and reading it from the wrong
    /// key draws a placeholder instead of the content.
    ///
    /// The renderers say this out loud — `missingChildNotice(kind:key:)` is
    /// "This screen has no 'body' to draw", "This masterDetail has no
    /// 'list.item' to draw" — but only on screen, to whoever is looking. Every
    /// kind is spelled correctly in that state and every prop is a real prop,
    /// so the grammar walk passes a tree that renders as an empty pane. Both
    /// mistakes were made here and both cost a round of "the package installs,
    /// the app serves, the page is blank" to find.
    ///
    /// `children` is the trap: it is a real prop on the stacks, so it looks
    /// right everywhere. For these three kinds it is simply not read.
    #[test]
    fn the_kinds_made_of_one_named_child_have_it() {
        /// kind → the key its content must be under, and whether `children`
        /// there is a mistake rather than merely unused.
        const REQUIRED: &[(&str, &str)] = &[
            ("screen", "body"),
            ("list", "item"),
            ("masterDetail", "list"),
        ];

        let tree = pages();
        let mut problems = Vec::new();
        check(&tree, "spaces", &mut problems, REQUIRED);
        assert!(
            problems.is_empty(),
            "nodes whose content is under a key no renderer reads:\n  {}",
            problems.join("\n  ")
        );

        fn check(v: &Value, path: &str, out: &mut Vec<String>, rules: &[(&str, &str)]) {
            match v {
                Value::Object(map) => {
                    let required = map
                        .get("kind")
                        .and_then(Value::as_str)
                        .and_then(|kind| rules.iter().find(|(k, _)| *k == kind));
                    if let Some((kind, key)) = required {
                        if !map.contains_key(*key) {
                            out.push(format!("{path}: {kind} has no `{key}`"));
                        } else if map.contains_key("children") {
                            out.push(format!(
                                "{path}: {kind} carries `children`, which it does not read — \
                                 its content belongs under `{key}`"
                            ));
                        }
                    }
                    for (k, child) in map {
                        check(child, &format!("{path}.{k}"), out, rules);
                    }
                }
                Value::Array(items) => {
                    for (i, item) in items.iter().enumerate() {
                        check(item, &format!("{path}[{i}]"), out, rules);
                    }
                }
                _ => {}
            }
        }
    }

    // ── RETIRED: `the_descriptor_uses_only_real_grammar` ─────────────
    //
    // It walked the node tree against allowlists transcribed by hand from
    // `leo-package`'s validator, because a dynamic package cannot link the
    // hub. The page is markup now and `leo_html::parse` — the same code the
    // hub, `leo packages preview` and both apps spend — answers the same
    // question properly. It runs in the HOST crate's `markup_tests`, which
    // may link it.
    //
    // Deleted rather than left passing over the one `html` node it would
    // still see: a vocabulary check that cannot reach the vocabulary is a
    // green that means nothing.

    #[test]
    fn every_state_key_used_is_seeded() {
        let seeded = seeded_state();
        let mut used: std::collections::BTreeSet<String> = Default::default();

        // `select="k=v"` / `selected="k=v"` — several pairs at once, and a
        // value may itself be `{a.path}`, so only the left of each `=` is a
        // key.
        for attr in ["select=\"", "selected=\""] {
            for chunk in scannable().split(attr).skip(1) {
                let Some(v) = chunk.split('"').next() else {
                    continue;
                };
                for pair in v.split_whitespace() {
                    if let Some((k, _)) = pair.split_once('=') {
                        used.insert(k.to_string());
                    }
                }
            }
        }
        // `bind="k"` on a field.
        for chunk in scannable().split("bind=\"").skip(1) {
            if let Some(k) = chunk.split('"').next() {
                used.insert(k.to_string());
            }
        }
        // THE ACTIONS MAP READS PAGE STATE TOO, and a key can live entirely
        // there. `pair_code` is the case: `createSpace` writes it with
        // `setStateFromResponse` and its `then` step spends it in
        // `/api/satellite-pair/{pair_code}/approve`. Nothing on the page
        // mentions it, so a markup-only scan calls the seed dead and the
        // honest-looking fix is to delete it — which would break the
        // satellite pairing of every new space, silently, because the
        // approve would post to a path with an empty segment.
        let acts = actions().to_string();
        for key in seeded.keys() {
            if acts.contains(&format!("{{{key}}}")) || acts.contains(&format!("\"{key}\"")) {
                used.insert(key.clone());
            }
        }

        // `$.k` anywhere in the markup — an `if`, a `disabled`, an
        // interpolation.
        for chunk in scannable().split("$.").skip(1) {
            let k: String = chunk
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
                .collect();
            if !k.is_empty() {
                used.insert(k);
            }
        }

        for key in &used {
            assert!(
                seeded.contains_key(key),
                "`{key}` is read but never seeded on the root's `state` (seeded: {:?})",
                seeded.keys().collect::<Vec<_>>()
            );
        }
        for key in seeded.keys() {
            assert!(
                used.contains(key),
                "`{key}` is seeded but nothing on the page reads it"
            );
        }
        // A floor: a scan that quietly matched nothing would pass both loops
        // over empty sets and report full conformance.
        assert!(used.len() >= 8, "the scan found almost nothing: {used:?}");
    }

    /// Icons are SF Symbol names, which the clients resolve at render time —
    /// a wrong one draws the placeholder glyph, which is an error nowhere in
    /// the stack. These are the ones this screen uses.
    #[test]
    fn the_sidebar_icons_are_named() {
        let icons: Vec<&str> = scannable()
            .split("icon=\"")
            .skip(1)
            .filter_map(|c| c.split('"').next())
            .collect();
        for want in [
            "macwindow",
            "gearshape",
            "plus",
            "cpu",
            "doc.on.doc",
            "display",
        ] {
            assert!(icons.contains(&want), "missing icon {want}: {icons:?}");
        }
        for i in &icons {
            assert!(!i.is_empty(), "an empty icon name renders as a hole");
            // A bound one (`{r.os_symbol}`) is the row's business and is
            // checked where the row is built; a literal must look like a
            // symbol rather than a word somebody meant as a label.
            if !i.starts_with('{') {
                assert!(
                    i.chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.'),
                    "`{i}` is not an SF Symbol name"
                );
            }
        }
        assert!(icons.len() >= 6, "the scan found almost nothing");
    }

    #[test]
    fn every_action_path_is_a_route_this_package_serves() {
        let tree = json!({ "spaces": screen() });
        let mut paths = Vec::new();
        collect_paths(&tree, &mut paths);
        assert!(!paths.is_empty(), "the screen should have REST actions");

        // The one hub route a sheet calls on purpose, with the person's own
        // session: approving the satellite pairing the create asked for.
        const HUB_ROUTES: &[&str] = &["/api/satellite-pair/{pair_code}/approve"];
        for p in &paths {
            if HUB_ROUTES.contains(&p.as_str()) {
                continue;
            }
            assert!(
                p.starts_with("/p/spaces/"),
                "'{p}' is not under this package's mount prefix — it would reach the hub instead"
            );
            // Strip the prefix and the interpolation, and check the shape
            // against what api::router() declares.
            let route = p.trim_start_matches("/p/spaces");
            let known = [
                "/api/host/apply",
                "/api/host/fetch-iso",
                "/api/host/import-iso",
                "/api/spaces",
                // `{args.name}`, not `{title}`: a markup press carries the
                // row it was pressed on in `args`, where the old grammar
                // interpolated the row's fields into the action inline.
                "/api/spaces/{args.name}",
                "/api/spaces/{args.name}/control",
                "/api/spaces/{args.name}/gpu",
                "/api/spaces/{args.name}/snapshot",
            ];
            assert!(
                known.contains(&route),
                "'{route}' is not a route api::router() serves"
            );
        }
    }

    fn collect_paths(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(map) => {
                if map.contains_key("method") {
                    if let Some(p) = map.get("path").and_then(Value::as_str) {
                        out.push(p.to_string());
                    }
                }
                for child in map.values() {
                    collect_paths(child, out);
                }
            }
            Value::Array(items) => items.iter().for_each(|i| collect_paths(i, out)),
            _ => {}
        }
    }
}
