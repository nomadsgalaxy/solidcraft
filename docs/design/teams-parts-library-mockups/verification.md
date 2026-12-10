# Verification

Checked on 2026-12-10. The local review branch is `scratch/teams-parts-library`, pinned to phase 2 at `b7a51ced8d`.

- The real `solidcraft-ui-egui` native example built successfully on build-arch through `~/work/slot`, with `CARGO_BUILD_JOBS=8` and an in-tree target directory. The first build used the normal CI profile; capture iterations disabled optimization/debug information for the UI crate only. Geometry dependencies retained the CI profile.
- Captured 21 scenes in four independent variants: desktop 1280 × 720 and phone 390 × 844, Light and Dark. The Rust verifier checked all 84 PNG dimensions and recorded SHA256 hashes in the local `manifest.json`. The copied PNGs also passed `sha256sum -c` locally. No pixels were recolored or resized to produce the variants.
- Inspected the source chooser, selection/details, Open/Save As, native sign-in, account, Review and disconnected compositions. The narrow picker uses the shared dropdown rather than squeezing filenames beside the desktop project rail. Sign-in notes use the shared wrapping Note component.
- The real drag/drop input sequence produced one linked Bracket component with `found=true` in all four runs. The Browser tree and model show the inserted component. File context menus use the real library menu.
- The scratch source patch passes reverse-apply checking against this working tree, and `git diff --check` passes. Capture source files were formatted on the build host. The build emitted the existing `std::f32::EPSILON` deprecation warning in vendored egui; no new compilation errors remain.
- The private Xvfb display closed after capture. No large temporary files were written under `/tmp`. Source, example designs, logs and build output stayed in the task-owned directory on the build host.
- Upstream was checked again: public `origin/main` is `f1183bcd21`; the fork's `teams-phase2` is `559685731b`. Captures remain pinned to the requested `b7a51ced8d`. No rebase, integration conflict, commit, push, PR, deployment or release was part of this design task.

## Limits

These are native UI mockups with example data. The source switch, account menu, connection states and picker use real kit compositions with fixture state. Their network/authentication dispatch is not implemented. Team files are local stand-ins, and Review uses the local markup store behind the proposed team presentation. The picker pictures use the normal missing-preview placeholder; library cards have actual generated model thumbnails.

The shared narrow workspace still keeps a library column and a bounded horizontal extent. Review's narrow thread overlays its list, and compact footer hints can reduce to an icon. These captures show the current host behavior; they do not establish browser, touch, keyboard/accessibility or full production acceptance. The design requires normal shared-host admission and text/focus checks during implementation.

No wasm build, full repository CI, OAuth transaction, keychain operation, live Team save/conflict or server Review operation is claimed. Their required checks are listed in [the API addendum](../teams-parts-library-api.md#required-implementation-acceptance).
