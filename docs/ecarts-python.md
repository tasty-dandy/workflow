# Écarts avec la version Python

Les scripts sont compatibles et les réponses identiques sur les 848 cas de
comparaison (`tools/golden`), en dehors des points ci-dessous, tous volontaires.

## Corrections

- `@Doc['nom complet']` garde les espaces de la clé ; Python les retirait et ne
  trouvait donc rien.
- Un argument donné deux fois dans l'appel d'une règle est refusé, que la règle
  soit écrite en code ou en script.
- Charger deux fois le même nom et la même version de workflow est refusé.
- Un `INCLUDE` introuvable est toujours refusé, même hors d'un répertoire.
- Un `$_result` dont `EventId` ou `TaskId` est illisible donne une erreur
  `InvalidIncomingEventFormat`.
- En cas d'erreur, rien n'est écrit : ni le stockage, ni les autres sorties. Au
  moment de valider, le stockage passe en premier.
- `last_update_date` change à chaque événement intégré.
- Stockage SQL : un événement qui fait avancer deux workflows est gardé dans les
  deux ; en Python, le second prenait la ligne du premier.
- L'aperçu d'un artefact écrit en `expression` fonctionne ; il échouait en Python.
- `$.action.label`, dans un template de message, donne le libellé du
  `DEFINE ACTION` ; il était toujours vide en Python.
- Une erreur dans un template de message cite l'action concernée
  (`ErrorKind::Template`).

## Comportements propres à Rust

- Le stockage SQL prend en charge SQLite et PostgreSQL. Les tables portent les
  mêmes noms qu'en Python, avec d'autres clés : une base créée par la version
  Python **n'est pas relue telle quelle**. Les colonnes `cancel_message` et
  `result_cancel_message`, jamais remplies par le moteur, n'existent plus.
- Un verrou entre processus est fourni pour PostgreSQL.
- L'horloge se donne au moteur (`Engine::with_clock`), elle n'est pas globale.
- Une propriété du socle à `null` compte comme absente.
- Les schémas sont vérifiés dès leur enregistrement, et `format: date-time` est
  réellement contrôlé (les dates ISO sans fuseau sont acceptées).
- Dans une expression, `texte * nombre` et `date - date` valent `NULL`.
- Le journal écrit les arguments en JSON : `Regle(seuil=500) -> true`.
- Une erreur dans un fragment cite le fichier du fragment.
