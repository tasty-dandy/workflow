/* Pont vers le moteur Rust, compilé en WebAssembly et exécuté dans la page.
 * Aucune donnée ne quitte le navigateur. */
(function () {
  "use strict";

  // wasm/engine.js est généré par `apps/playground-web/build.sh`.
  var ready = wasm_bindgen({module_or_path: "wasm/engine_bg.wasm"});

  /** Appelle le moteur ; `body` est un objet JSON, ou rien. */
  window.UrbanWorkflow.callEngine = function (path, body) {
    return ready.then(function () {
      return JSON.parse(wasm_bindgen.call(path, body === undefined ? "" : JSON.stringify(body)));
    }).catch(function (error) {
      console.error(path, error);
      throw error;
    });
  };
})();
