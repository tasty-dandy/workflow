// Extrait les exemples de la page : node examples.js examples.js sortie.json
const fs = require("fs");
global.window = global;
global.UrbanWorkflow = { define() {} };
(0, eval)(fs.readFileSync(process.argv[2], "utf8"));
fs.writeFileSync(process.argv[3], JSON.stringify(global.UrbanWorkflow.examples));
