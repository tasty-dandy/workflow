# urban-workflow (Rust)

Portage en Rust de https://github.com/gaelgael5/urban-workflow. Voir README.md
pour l'organisation et l'avancement.

- Branches : travailler sur une branche tirée de `dev`, la fusionner dans `dev`
  quand elle est stable. À la fin d'une étape, ouvrir une PR vers `main` : elle
  est fusionnée par le propriétaire, et cette fusion publie sur crates.io.
- Le comportement de référence est celui de la version Python. Un écart
  volontaire s'inscrit dans `docs/ecarts-python.md`.
- Les messages d'erreur du langage sont ceux de Python (en anglais) ; la
  documentation et les commentaires sont en français.
- Une évolution du langage touche `src/dsl/`, `grammar/` et `docs/guide-dsl.md`.
- Pas de `unwrap`/`expect` hors tests (refusé par clippy).
- Avant de pousser : `cargo fmt`, `cargo clippy --workspace --all-targets`,
  `cargo test --workspace`, et `cargo test -p urban-workflow --all-features` si le
  stockage SQL change.
