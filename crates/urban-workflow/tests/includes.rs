//! `INCLUDE` : fragments fournis ou lus dans un répertoire.

use std::fs;
use std::path::PathBuf;

use urban_workflow::dsl::surface::Surface;
use urban_workflow::{ErrorKind, Result, WorkflowLoader, WorkflowScript};

const MAIN: &str = "
INCLUDE 'commun.wf'
NAME Dossier
DEFINE EVENT Ouvrir;
INITIALIZE WORKFLOW ON EVENT Ouvrir SWITCH Debut
DEFINE STATE Debut ON ENTER STATE EXECUTE Prevenir(qui = responsable);
";
const FRAGMENT: &str = "FRAGMENT NAME commun
DEFINE ACTION Prevenir (TEXT qui);
DEFINE CONST responsable 'Ana';
";

#[test]
fn a_fragment_brings_its_declarations() -> Result<()> {
    let fragment = WorkflowScript::parse("commun.wf", FRAGMENT)?;
    let config = WorkflowLoader::new().fragment(fragment).load(MAIN)?;
    assert!(config.functions.contains_key("Prevenir"));
    assert!(config.constants.contains_key("responsable"));
    Ok(())
}

#[test]
fn a_missing_fragment_is_refused() {
    let error = WorkflowLoader::new()
        .load(MAIN)
        .map(|_| ())
        .map_err(|e| e.kind());
    assert_eq!(error, Err(ErrorKind::Io));
}

#[test]
fn an_error_in_a_fragment_names_its_file() -> Result<()> {
    let twice = format!("{FRAGMENT}DEFINE CONST responsable 'Bob';\n");
    let fragment = WorkflowScript::parse("commun.wf", &twice)?;
    let loaded = WorkflowLoader::new().fragment(fragment).load(MAIN);
    let message = loaded.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(message.starts_with("commun.wf:4:"), "{message}");
    Ok(())
}

#[test]
fn a_directory_is_loaded_with_its_fragments() -> Result<()> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("includes");
    fs::create_dir_all(&directory)
        .and_then(|()| {
            fs::write(directory.join("dossier.wf"), MAIN)?;
            fs::write(directory.join("commun.wf"), FRAGMENT)?;
            fs::write(directory.join("notes.txt"), "ignoré")
        })
        .map_err(|e| urban_workflow::Error::new(ErrorKind::Io, e.to_string()))?;
    let configs = WorkflowLoader::new().load_directory(&directory, "wf")?;
    let names: Vec<_> = configs.iter().map(|config| config.name.as_str()).collect();
    assert_eq!(names, ["Dossier"]);
    Ok(())
}

#[test]
fn rendering_a_surface_is_stable() -> Result<()> {
    let source = MAIN.replace("INCLUDE 'commun.wf'\n", "");
    let once = Surface::extract(&source, "")?.render();
    assert_eq!(Surface::extract(&once, "")?.render(), once);
    Ok(())
}
