The Teams in-app design and mockups are ready for approval. Team files use the existing Parts library, with a source dropdown, the existing cards and CAD gestures, and a composed file detail region. The design covers both native and web providers, document bindings, native sign-in, Review comments and the phase-2 migration.

Files:

- Design: `docs/design/teams-parts-library.md`.
- Server/API additions: `docs/design/teams-parts-library-api.md`.
- Mockups and evidence: `docs/design/teams-parts-library-mockups/README.md` and `verification.md`.

The 84 original captures cover 21 scenes at desktop and phone width in Light and Dark. All dimensions and hashes passed verification; all four real drop sequences inserted a found linked Bracket component. Connection, provider and server-comment state are fixtures, so this is visual approval evidence, not backend or OAuth acceptance.

Four choices remain:

1. Approve the source dropdown and stacked file detail card inside the existing library.
2. Use Settings > Team accounts, retaining Preferences, or put accounts directly in Preferences.
3. Use attention marks on the library entry/source and keep the library closed by default.
4. Keep Review's 280-character reply editor initially or extend the shared editor to the server's 4000-character limit.

The scratch branch is `scratch/teams-parts-library`, based on the requested phase-2 snapshot. Builds and captures ran on build-arch through the slot with eight Cargo jobs. Nothing was committed, pushed, posted to GitHub or deployed.
