use editor_agent::notes_from_reply;

// A watching model's answer is data: capped, and never guessed when it cannot be read.
// GIVEN two scenes and an answer that names a third one and writes a very long shot
// WHEN the answer is read
// THEN only the two scenes get a note, with their own times and a shot of 160 characters
// AND an answer that is no list is an error, while an empty list is nothing found
#[test]
fn a_watching_answer_is_capped_and_not_guessed() {
    let spans = [(0, 1000), (1000, 2000)];
    let long = "x".repeat(5000);
    let reply = format!(
        "Sure: [{{\"scene\":1,\"shot\":\"{long}\",\"action\":\"pours\\nwater\"}},\
         {{\"scene\":3,\"shot\":\"no such scene\",\"action\":\"\"}}]"
    );

    let notes = notes_from_reply(&reply, &spans).unwrap();

    assert_eq!(notes.len(), 1);
    assert_eq!((notes[0].from_ms, notes[0].to_ms), (0, 1000));
    assert_eq!(notes[0].shot.len(), 160);
    assert_eq!(notes[0].action, "pours water");
    assert_eq!(notes_from_reply("I cannot see them", &spans), None);
    assert_eq!(notes_from_reply("[]", &spans), Some(Vec::new()));
}

// A list that the model sent twice is read once.
// GIVEN one scene and an answer with its list, two code fences and the same list again
// WHEN the answer is read
// THEN the scene gets one note
#[test]
fn a_list_sent_twice_is_read_once() {
    let list = "[{\"scene\":1,\"shot\":\"close\",\"action\":\"pours\"}]";
    let reply = format!("{list}\n```\n```json\n{list}");

    let notes = notes_from_reply(&reply, &[(0, 1000)]).unwrap();

    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].shot, "close");
}
