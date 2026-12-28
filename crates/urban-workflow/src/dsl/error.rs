use std::fmt;

/// Une erreur de syntaxe positionnée. Les lignes commencent à 1, les
/// colonnes et l'index à 0, en caractères.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    /// Message.
    pub message: String,
    /// Fichier ou script fautif ; vide si inconnu.
    pub filename: String,
    /// Ligne.
    pub line: usize,
    /// Colonne.
    pub column: usize,
    /// Position dans la source.
    pub index: usize,
    /// Mot fautif.
    pub text: String,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.filename.is_empty() {
            write!(f, "{}:", self.filename)?;
        }
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}
