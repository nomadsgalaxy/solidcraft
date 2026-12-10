# Parts library Teams mockups

Design review for [Team files in the Parts library](../teams-parts-library.md). These are real egui/SolveApp renders from the scratch branch `scratch/teams-parts-library`, based on phase 2 at `b7a51ced8d`. Nothing was pushed or deployed. All identities, locations and models are example data.

## Read the captures

Each scene has independent desktop 1280 × 720 and phone-width 390 × 844 renders, in SolidCraft Light and Dark. Phone captures use the existing Compact header. They are narrow native windows, not browser or touch-device acceptance. PNGs are generated review evidence and ignored by git. All 84 dimensions and hashes were verified; see [verification](verification.md) for the interaction evidence and limits.

| Scene | Desktop Light / Dark | Phone Light / Dark |
| --- | --- | --- |
| Local folders | [Light](desktop-light-local.png) / [Dark](desktop-dark-local.png) | [Light](phone-light-local.png) / [Dark](phone-dark-local.png) |
| Source chooser open | [Light](desktop-light-source-switch.png) / [Dark](desktop-dark-source-switch.png) | [Light](phone-light-source-switch.png) / [Dark](phone-dark-source-switch.png) |
| Team root, projects and Recent | [Light](desktop-light-team-root.png) / [Dark](desktop-dark-team-root.png) | [Light](phone-light-team-root.png) / [Dark](phone-dark-team-root.png) |
| Project folder and file cards | [Light](desktop-light-project.png) / [Dark](desktop-dark-project.png) | [Light](phone-light-project.png) / [Dark](phone-dark-project.png) |
| Recent team files | [Light](desktop-light-recent.png) / [Dark](desktop-dark-recent.png) | [Light](phone-light-recent.png) / [Dark](phone-dark-recent.png) |
| Selected file and detail card | [Light](desktop-light-detail.png) / [Dark](desktop-dark-detail.png) | [Light](phone-light-detail.png) / [Dark](phone-dark-detail.png) |
| File context menu | [Light](desktop-light-library-context.png) / [Dark](desktop-dark-library-context.png) | [Light](phone-light-library-context.png) / [Dark](phone-dark-library-context.png) |
| Drag card toward assembly | [Light](desktop-light-library-drag.png) / [Dark](desktop-dark-library-drag.png) | [Light](phone-light-library-drag.png) / [Dark](phone-dark-library-drag.png) |
| Linked component inserted | [Light](desktop-light-library-dropped.png) / [Dark](desktop-dark-library-dropped.png) | [Light](phone-light-library-dropped.png) / [Dark](phone-dark-library-dropped.png) |
| Existing File menu entry | [Light](desktop-light-file-menu.png) / [Dark](desktop-dark-file-menu.png) | [Light](phone-light-file-menu.png) / [Dark](phone-dark-file-menu.png) |
| Open from a team server | [Light](desktop-light-open.png) / [Dark](desktop-dark-open.png) | [Light](phone-light-open.png) / [Dark](phone-dark-open.png) |
| Save As to a team server | [Light](desktop-light-save-as.png) / [Dark](desktop-dark-save-as.png) | [Light](phone-light-save-as.png) / [Dark](phone-dark-save-as.png) |
| Review comments and reply | [Light](desktop-light-review-note.png) / [Dark](desktop-dark-review-note.png) | [Light](phone-light-review-note.png) / [Dark](phone-dark-review-note.png) |
| Native server URL | [Light](desktop-light-connect-url.png) / [Dark](desktop-dark-connect-url.png) | [Light](phone-light-connect-url.png) / [Dark](phone-dark-connect-url.png) |
| Waiting for system-browser sign-in | [Light](desktop-light-connect-browser.png) / [Dark](desktop-dark-connect-browser.png) | [Light](phone-light-connect-browser.png) / [Dark](phone-dark-connect-browser.png) |
| Connected device | [Light](desktop-light-connect-success.png) / [Dark](desktop-dark-connect-success.png) | [Light](phone-light-connect-success.png) / [Dark](phone-dark-connect-success.png) |
| Signed-in Settings/account menu | [Light](desktop-light-account.png) / [Dark](desktop-dark-account.png) | [Light](phone-light-account.png) / [Dark](phone-dark-account.png) |
| Disconnected source | [Light](desktop-light-disconnected.png) / [Dark](desktop-dark-disconnected.png) | [Light](phone-light-disconnected.png) / [Dark](phone-dark-disconnected.png) |
| Keychain unavailable | [Light](desktop-light-connect-keychain.png) / [Dark](desktop-dark-connect-keychain.png) | [Light](phone-light-connect-keychain.png) / [Dark](phone-dark-connect-keychain.png) |
| Expired sign-in | [Light](desktop-light-connect-expired.png) / [Dark](desktop-dark-connect-expired.png) | [Light](phone-light-connect-expired.png) / [Dark](phone-dark-connect-expired.png) |
| Preview-only permission | [Light](desktop-light-permission.png) / [Dark](desktop-dark-permission.png) | [Light](phone-light-permission.png) / [Dark](phone-dark-permission.png) |

## What is real, and what is proposed

The workspace, measured app bar, Parts library shared panel, file/folder cards, size control, filter, thumbnails, selection highlight, context menu, drag payload and linked component insertion are the actual application code. The harness writes small analytic box designs and navigates actual example folders. The Review scene uses the real markup commands, list, pin and thread card, with bob and alice messages.

The source selector, selected-file detail region, account menu, connection windows and provider-backed picker are scratch compositions of the real kit. Team folders are stand-ins on disk, not a running team server. The picker reuses Window's page-list navigation on desktop and Home's dropdown pattern on narrow hosts, plus named rows, preview placeholders and the left footer slot; it has no HTTP dispatch. The account popup is anchored to the measured Settings target. Connection screens are enumerated example states; no browser sign-in, token storage or revocation runs in this harness. Review uses the local store to show the proposed server-backed presentation; a scratch seam hides unsupported Rejected and attachment actions and labels the fixture as a team file. The disconnected scene shows the source notice; document binding and failed-save status remain the design contract, rather than a working server fixture. No backend, wasm or account-security acceptance is claimed.

For the phone Review scene, the harness explicitly closes the Browser using the existing `view.browser` command to leave room for the thread. Phone drag uses the normal narrow library admission and a visible point in the model viewport. Other phone scenes retain the existing narrow shared-panel admission, including its bounded horizontal workspace. This is a review layout choice, not a new phone default. The design still needs browser and touch interaction testing.

## Reproduce

Source and output are isolated at `~/work/teams-parts-library-design` on build-arch. Every build/render runs through `~/work/slot`, with `CARGO_BUILD_JOBS=8`, an in-tree target directory and `nice`. No build ran on the desktop. The capture source is in [capture/](capture/); `teams_mockups.rs` is also the native example at `crates/ui-egui/examples/teams_mockups.rs`. The scratch library seam is in `parts_library.rs`, Review capability presentation is in `review_pins.rs`, and `lib.rs` includes the capture-only composition module. Do not merge those seams into production. A copy of the small [scratch UI patch](capture/scratch-ui.patch) is included: apply it to `b7a51ced8d`, copy this capture folder to its documented path and copy `teams_mockups.rs` into the examples directory to reproduce the source setup.

```sh
cd ~/work/teams-parts-library-design
CARGO_BUILD_JOBS=8 CARGO_TARGET_DIR="$PWD/target" ~/work/slot nice \
  cargo build --profile ci \
  --config profile.ci.package.solidcraft-ui-egui.opt-level=0 \
  --config profile.ci.package.solidcraft-ui-egui.debug=false \
  -p solidcraft-ui-egui --example teams_mockups
CARGO_BUILD_JOBS=8 ~/work/slot nice \
  bash docs/design/teams-parts-library-mockups/capture/run.sh
CARGO_BUILD_JOBS=8 ~/work/slot nice rustc --edition 2024 \
  docs/design/teams-parts-library-mockups/capture/verify.rs -o target/teams-capture-verify
CARGO_BUILD_JOBS=8 ~/work/slot nice target/teams-capture-verify captures
```

`run.sh` uses a private Xvfb display and the existing extracted X11 runtime on the build host. It can take scene names to capture a subset. The UI crate is unoptimized for the capture rebuild; geometry dependencies use the normal CI profile. These images are layout evidence, not performance measurements. Images come directly from eframe's screenshot callback; they are not resized copies or recolored screens. The injected drag sequence presses the actual card, moves it to the viewport and releases for the dropped scene. Review selects the actual row. The fixture logs the result of `component.links` after the drop.

The design and mockups do not constitute a production feature arc, so no production commit or full CI run is claimed. Before implementation lands, use the acceptance gates in the [API addendum](../teams-parts-library-api.md#required-implementation-acceptance).
