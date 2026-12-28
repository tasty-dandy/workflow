# Le langage `expression`

Un script `expression` contient **une seule expression**, qui donne le
résultat de la règle. Un `;` final est toléré.

## Plusieurs lignes et commentaires

Le script s'écrit sur autant de lignes que nécessaire. Les commentaires
`-- …` (jusqu'à la fin de la ligne) et `/* … */` sont permis partout :

```sql
-- urgente.expr : réclamation à traiter en priorité
CONTAINS(@IncomingEvent.Libelle, 'urgent')
    /* le montant majoré de 20 % dépasse le plafond */
    OR @IncomingEvent.Montant * 1.2 > plafond
```

## Valeurs

| Écriture | Valeur |
|---|---|
| `42` | entier |
| `1.5` | décimal (le point est obligatoire des deux côtés : `0.5`, pas `.5`) |
| `'texte'` | texte ; une apostrophe s'écrit `''` : `'l''offre'` |
| `TRUE`, `FALSE` | booléens |
| `NULL` | absence de valeur |

Les nombres négatifs s'écrivent avec le moins unaire : `-5`.

## Références

| Écriture | Ce qu'elle désigne |
|---|---|
| `seuil` | un **paramètre** de la déclaration qui référence le script |
| `plafond_urgence` | une **constante** `DEFINE CONST` du workflow, même déclarée après la règle |
| `@IncomingEvent.Montant` | une propriété de l'événement entrant (socle + payload), avec `.Client.Pays`, `[0]`, `['nom']` |
| `@state.CreationDate` | l'instance de l'état du bloc où la règle est **appelée** (socle `Name`, `Uuid`, `CreationDate`, `EventId` et champs du schéma de l'état) |
| `@Workflow.ExternalId` | les autres chemins `@` du DSL ([guide-dsl.md](guide-dsl.md) §4) |

Un paramètre masque une constante du même nom. **Un nom nu inconnu est une
erreur**, contrairement aux arguments d'appel du DSL où il devient un
texte : dans un script, un texte prend toujours des apostrophes. Une faute
de frappe (`seuill`) ne devient donc pas silencieusement la chaîne
`'seuill'`.

## Opérateurs

| Famille | Opérateurs | Exemple |
|---|---|---|
| calcul | `-x`, `*`, `/`, `+`, `-` | `@IncomingEvent.Montant * 1.2 > plafond` |
| comparaison | `=`, `!=` (ou `<>`), `<`, `<=`, `>`, `>=` | `LENGTH(@IncomingEvent.Pieces) >= minimum` |
| appartenance | `x IN (a, b, …)`, `x NOT IN (…)` | `@IncomingEvent.Offre IN ('basic', 'premium')` |
| absence | `x IS NULL`, `x IS NOT NULL` | `@IncomingEvent.Montant IS NULL` |
| logique | `NOT`, `AND`, `OR`, parenthèses | `NOT (a OR b)` |

**Priorités**, de la plus forte à la plus faible :

1. moins unaire `-x` ;
2. `*` `/` ;
3. `+` `-` ;
4. comparaisons, `IN`, `IS NULL` ;
5. `NOT` ;
6. `AND` ;
7. `OR`.

`NOT a = b` se lit `NOT (a = b)`, et `a OR b AND c` se lit `a OR (b AND c)`.
En cas de doute, mettre des parenthèses.

`/` est une division décimale : `7 / 2` vaut `3.5`. `+` entre deux textes
les concatène.

Les mots-clés s'écrivent en **majuscules** (`AND`, `IN`, `NULL`…). `IN`,
`IS`, `NULL`, `TRUE` et `FALSE` sont des mots réservés du DSL : ils ne
peuvent plus servir de noms.

## Fonctions

Les noms de fonctions ne tiennent pas compte de la casse (`now()` =
`NOW()`).

| Fonction | Résultat | Exemple |
|---|---|---|
| `NOW()` | date et heure courantes (horloge du moteur) | `@IncomingEvent.Echeance < NOW()` |
| `DAYS_BETWEEN(debut, fin)` | nombre de jours (décimal) de `debut` à `fin` ; négatif si `fin` précède `debut` | `DAYS_BETWEEN(@state.CreationDate, NOW()) >= 3` |
| `HOURS_BETWEEN(debut, fin)` | idem en heures | `HOURS_BETWEEN(@IncomingEvent.EventDate, NOW()) < 24` |
| `MINUTES_BETWEEN(debut, fin)` | idem en minutes | |
| `LENGTH(x)` | longueur d'un texte, d'une liste ou d'un objet ; `NULL` pour autre chose | `LENGTH(@IncomingEvent.Pieces) >= 2` |
| `CONTAINS(conteneur, element)` | texte : sous-chaîne ; liste : élément présent ; objet : clé présente | `CONTAINS(@IncomingEvent.Libelle, 'urgent')` |

Une fonction inconnue ou un nombre d'arguments faux est refusé au
chargement.

## Sémantique : une règle ne fait jamais échouer le traitement

Un événement mal formé ne doit pas interrompre le moteur. Les données
imprévues donnent donc une valeur, jamais une exception :

| Situation | Résultat |
|---|---|
| propriété absente du document (`@IncomingEvent.Inexistant`) | `NULL` |
| comparaison d'ordre (`<`, `>`…) avec `NULL` ou des types incompatibles (`5 > 'a'`) | faux |
| `=` entre types différents (`5 = '5'`) | faux ; `!=` vrai |
| calcul avec `NULL`, types incompatibles ou division par zéro | `NULL`, ce qui rend fausse la comparaison qui suit |
| `NULL` lu par `AND`, `OR` ou `NOT` | faux (donc `NOT x` est vrai quand `x` vaut `NULL`) |
| `x IN (…)` avec `x` à `NULL` | vrai seulement si la liste contient `NULL` |

Conséquence à connaître : `NOT (@IncomingEvent.Montant > 100)` est **vrai**
quand `Montant` est absent. Pour exiger la présence, l'écrire :
`@IncomingEvent.Montant IS NOT NULL AND @IncomingEvent.Montant <= 100`.

**Pas de conversion implicite des données de l'événement.** Les valeurs
arrivent avec leur type JSON : un montant envoyé en texte (`"Montant":
"1500"`) n'est pas un nombre, et `> 1000` est faux. C'est le rôle du
schéma de l'événement (`AS @schema`) de garantir les types.

**Dates.** Dans les documents, les dates sont des textes ISO 8601
(`2026-11-05T10:00:00Z`). Elles sont converties en dates dès que l'autre
côté d'une comparaison est une date (`NOW()`), et par les fonctions
`*_BETWEEN`. Deux textes restent comparés comme des textes. Une date sans
fuseau comparée à une date avec fuseau donne faux (ou `NULL` pour un écart).
