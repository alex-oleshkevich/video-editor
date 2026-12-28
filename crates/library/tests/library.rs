#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use editor_core::MediaKind;
use editor_library::{Filter, Library, LibraryError, NewItem, Origin};

const LIMIT: u32 = 100;

fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("editor-library-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn source(folder: &Path) -> PathBuf {
    let path = folder.join("cat.gif");
    std::fs::write(&path, b"picture").unwrap();
    path
}

fn item(name: &str, description: &str) -> NewItem {
    NewItem {
        kind: MediaKind::Image,
        name: name.into(),
        description: description.into(),
        is_meme: false,
        duration_micros: 0,
        width: 10,
        height: 10,
        has_audio: false,
        origin: Origin::Own,
    }
}

fn names(library: &Library, query: &str) -> Vec<String> {
    let found = library.list(Filter::All, query, LIMIT).unwrap();
    found.into_iter().map(|item| item.name).collect()
}

// GIVEN a sound and an image tagged "bright"
// WHEN the search asks for one audio result
// THEN the sound still matches with the image present
#[test]
fn library_kind_filters_before_limiting_results() {
    let folder = folder("kind");
    let mut library = Library::open(&folder.join("library")).unwrap();
    let file = source(&folder);
    let sound = NewItem {
        kind: MediaKind::Audio,
        has_audio: true,
        ..item("Jingle", "bright")
    };
    let added = library.add(&file, sound).unwrap();
    library.add(&file, item("Illustration", "bright")).unwrap();

    let found = library
        .list_kind(Filter::All, Some(MediaKind::Audio), "bright", 1)
        .unwrap();
    assert_eq!(found[0].library_id, added.library_id);
}

// A person finds an item by a part of a word, in any case, also in Russian.
// GIVEN a library with "Кот зевает" described as 'слишком "мелко" * AND' and "Coffee"
// WHEN the person searches "ЗЕВА", "ко", "мелко", a query with quotes, "*" and "%"
// THEN each query finds only the items whose text holds it
// AND the file of an added item is a copy inside the library
#[test]
fn search_finds_a_part_of_a_word_and_treats_the_query_as_data() {
    let folder = folder("search");
    let mut library = Library::open(&folder.join("library")).unwrap();
    let file = source(&folder);
    let cat = library
        .add(&file, item("Кот зевает", "слишком \"мелко\" * AND"))
        .unwrap();
    library.add(&file, item("Coffee", "")).unwrap();

    for query in ["ЗЕВА", "ко", "мелко", "\"мелко\"", "* and", "*", "\"кот"] {
        assert_eq!(names(&library, query), ["Кот зевает"], "{query}");
    }
    for query in ["%", "_", "пёс"] {
        assert!(names(&library, query).is_empty(), "{query}");
    }
    assert_eq!(names(&library, "").len(), 2);
    let copy = library.path_of(&cat).unwrap();
    assert!(copy.starts_with(folder.join("library")));
    assert_eq!(std::fs::read(copy).unwrap(), b"picture");
}

// A renamed meme is found by its new text, and removing it deletes its file.
// GIVEN a library with one item
// WHEN the person renames it, marks it as a meme and then removes it
// THEN the filter "memes" finds it by the new name only
// AND after removal it has no row and no file, and the original stays
#[test]
fn an_item_can_be_changed_and_removed() {
    let folder = folder("remove");
    let mut library = Library::open(&folder.join("library")).unwrap();
    let file = source(&folder);
    let added = library.add(&file, item("Cat", "")).unwrap();

    library
        .update(added.library_id, "Dog", "surprised", true)
        .unwrap();

    assert_eq!(
        library.list(Filter::Memes, "surpr", LIMIT).unwrap().len(),
        1
    );
    assert!(names(&library, "cat").is_empty());

    library.remove(added.library_id).unwrap();

    assert!(names(&library, "").is_empty());
    assert!(!library.path_of(&added).unwrap().exists());
    assert!(file.exists());
}

// A file name in the database that points out of the library is refused.
// GIVEN a row whose file name is "../cat.gif"
// WHEN the app asks for its path or removes the item
// THEN the path is refused
// AND the file outside the library stays
#[test]
fn a_hostile_file_name_is_refused() {
    let folder = folder("hostile");
    let mut library = Library::open(&folder.join("library")).unwrap();
    let file = source(&folder);
    library.add(&file, item("Cat", "")).unwrap();
    let database = rusqlite::Connection::open(folder.join("library/library.db")).unwrap();
    database
        .execute("UPDATE items SET file = '../../cat.gif'", [])
        .unwrap();
    let hostile = library.list(Filter::All, "", LIMIT).unwrap().remove(0);

    let path = library.path_of(&hostile);
    library.remove(hostile.library_id).unwrap();

    assert!(matches!(path, Err(LibraryError::UnsafeFile)));
    assert!(file.exists());
}

// A library of a newer app is left alone.
// GIVEN a database with schema version 2
// WHEN the app opens the library
// THEN it is refused as made by a newer version
#[test]
fn a_newer_schema_is_refused() {
    let folder = folder("newer");
    let database = rusqlite::Connection::open(folder.join("library.db")).unwrap();
    database.pragma_update(None, "user_version", 2).unwrap();

    let opened = Library::open(&folder);

    assert!(matches!(opened, Err(LibraryError::Newer)));
}

// GIVEN a library of memes described in Russian and English
// WHEN the person or the agent searches by words in another order and with other endings
// THEN the items with all the words come, and without one, those with some of them
#[test]
fn words_are_found_in_any_order_and_with_any_ending() {
    let folder = folder("words");
    let mut library = Library::open(&folder.join("library")).unwrap();
    let file = source(&folder);
    for (name, description) in [
        ("squint", "Кот щурится: шрифт слишком мелкий"),
        ("loupe", "мелкая надпись под лупой"),
        ("laugh", "Они смеются, people laughing"),
    ] {
        library.add(&file, item(name, description)).unwrap();
    }

    assert_eq!(names(&library, "слишком мелко"), ["squint"]);
    assert_eq!(names(&library, "мелкий шрифт"), ["squint"]);
    assert_eq!(names(&library, "надписи мелкие"), ["loupe"]);
    assert_eq!(names(&library, "смеётся"), ["laugh"]);
    assert_eq!(names(&library, "laughs people"), ["laugh"]);
    assert_eq!(names(&library, "мелко и крупно"), ["loupe", "squint"]);
    assert!(names(&library, "дождь").is_empty());
}
