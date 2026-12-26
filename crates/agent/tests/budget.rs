#![allow(clippy::unwrap_used)]

mod support;

use std::thread;
use std::time::{Duration, Instant};

use editor_agent::{Confirmation, LedgerError, Limits, Model, Price, Scope, VideoRequest, Work};
use support::{DOLLAR, Folder, charge, limits};

// Two calls cannot both take the last money.
// GIVEN a task limit of $1.00 and two connections to one budget file
// WHEN both reserve $0.60 at the same time
// THEN exactly one gets the money
// AND the other is told that the limit does not leave enough
#[test]
fn two_parallel_reservations_cannot_both_take_the_last_money() {
    let folder = Folder::new();
    let (first, second) = (folder.ledger(), folder.ledger());
    first
        .set_limits_chosen_by_the_person(limits(DOLLAR))
        .unwrap();

    for round in 0..20 {
        let task = format!("task {round}");
        let taken = std::thread::scope(|scope| {
            let reserve = |ledger: editor_agent::Ledger| {
                let mut charge = charge("a/model", 600_000);
                charge.task_id = task.clone();
                scope.spawn(move || ledger.reserve(charge, None).map(drop))
            };
            let both = [reserve(first.clone()), reserve(second.clone())];
            both.map(|call| call.join().unwrap())
        });

        assert_eq!(taken.iter().filter(|call| call.is_ok()).count(), 1);
        assert!(
            taken
                .iter()
                .any(|call| matches!(call, Err(LedgerError::OverLimit { .. })))
        );
    }
}

// A crash does not give the money back.
// GIVEN a task limit of $1.00 and a reservation of $0.60 that got no price
// WHEN the app opens the budget file again
// THEN $0.40 is left
// AND a call of $0.60 is refused
#[test]
fn a_reservation_left_open_counts_as_spent() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    ledger
        .set_limits_chosen_by_the_person(limits(DOLLAR))
        .unwrap();
    drop(ledger.reserve(charge("a/model", 600_000), None).unwrap());
    drop(ledger);

    let ledger = folder.ledger();

    assert_eq!(
        ledger.left("task", "project").unwrap(),
        Some((Scope::Task, 400_000))
    );
    assert!(ledger.reserve(charge("a/model", 600_000), None).is_err());
}

// The strictest limit wins, and the person confirms a dear call.
// GIVEN limits of $2 a task, $5 a project and $1 a month, and a question above $0.50
// WHEN a call of $1.20 is reserved
// THEN the month limit refuses it and says $1.00 is left
// AND a call of $0.70 needs the person's yes, and passes with it
// AND its real price of $1.10 is written, though it is above the estimate
#[test]
fn the_strictest_limit_wins_and_a_dear_call_is_confirmed() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    ledger
        .set_limits_chosen_by_the_person(Limits {
            task: Some(2 * DOLLAR),
            project: Some(5 * DOLLAR),
            month: Some(DOLLAR),
            confirm_above: Some(500_000),
        })
        .unwrap();

    let refused = ledger.reserve(charge("a/model", 1_200_000), None);
    assert!(matches!(
        refused,
        Err(LedgerError::OverLimit {
            scope: Scope::Month,
            left_micro_dollars: DOLLAR,
            ..
        })
    ));
    let asked = ledger.reserve(charge("a/model", 700_000), None);
    assert!(matches!(asked, Err(LedgerError::NeedsConfirmation { .. })));

    let mut yes = Confirmation::given_by_the_person("task", 700_000);
    let reservation = ledger
        .reserve(charge("a/model", 700_000), Some(&mut yes))
        .unwrap();
    reservation.settle(1_100_000, Some(1));

    assert_eq!(ledger.spent_this_month().unwrap(), 1_100_000);
}

// One yes does not pay for more than it named.
// GIVEN a question above $0.10 and a yes for $0.70 in one task
// WHEN chat calls of $0.40 use it
// THEN the first passes and the second, over the $0.30 left, is asked again
// AND another task is asked, though the amount fits
// AND for a picture the yes is used once
#[test]
fn one_confirmation_is_bound_to_its_task_and_its_amount() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    let mut limits = limits(100 * DOLLAR);
    limits.confirm_above = Some(100_000);
    ledger.set_limits_chosen_by_the_person(limits).unwrap();
    let is_allowed = |work, task: &str, yes: &mut Confirmation| {
        let mut charge = charge("a/model", 400_000);
        (charge.work, charge.task_id) = (work, task.into());
        ledger.reserve(charge, Some(yes)).is_ok()
    };

    let mut yes = Confirmation::given_by_the_person("task", 700_000);
    assert!(!is_allowed(Work::Chat, "other", &mut yes));
    assert!(is_allowed(Work::Chat, "task", &mut yes));
    assert!(!is_allowed(Work::Chat, "task", &mut yes));

    let mut yes = Confirmation::given_by_the_person("task", 10 * DOLLAR);
    assert!(is_allowed(Work::Image, "task", &mut yes));
    assert!(!is_allowed(Work::Image, "task", &mut yes));
}

// A budget file of a newer app is not touched.
// GIVEN a budget file with schema version 2
// WHEN the app opens it
// THEN it is refused
#[test]
fn a_budget_file_of_a_newer_version_is_refused() {
    let folder = Folder::new();
    let file = folder.0.join("budget.db");
    rusqlite::Connection::open(&file)
        .unwrap()
        .pragma_update(None, "user_version", 2)
        .unwrap();

    assert!(matches!(
        editor_agent::Ledger::open(&file),
        Err(LedgerError::Newer)
    ));
}

// A cost that a busy file held back is not lost when the app closes.
// GIVEN a budget file that another writer holds
// WHEN a call is settled and the app closes its budget while the file is still held
// THEN settling does not wait for the file
// AND the next run reads the real cost
#[test]
fn a_held_back_cost_is_written_when_the_budget_closes() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    let reservation = ledger.reserve(charge("a/model", 500_000), None).unwrap();
    let other = rusqlite::Connection::open(folder.0.join("budget.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let started = Instant::now();
    reservation.settle(200_000, None);
    let settling = started.elapsed();
    let closing = thread::spawn(move || drop(ledger));
    thread::sleep(Duration::from_millis(300));
    other.execute_batch("COMMIT").unwrap();
    closing.join().unwrap();

    assert!(settling < Duration::from_secs(1));
    assert_eq!(folder.ledger().spent_this_month().unwrap(), 200_000);
}

// A length the model cannot make has no price, so it cannot pass a limit of nothing.
// GIVEN a video model that lists 5 and 10 seconds, and a task limit of $0
// WHEN videos of 0 and of 7 seconds are asked for
// THEN both are refused for having no price
#[test]
fn a_length_the_model_does_not_list_has_no_price() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    ledger.set_limits_chosen_by_the_person(limits(0)).unwrap();
    let model = Model {
        model_id: "a/video".into(),
        name: "Video".into(),
        inputs: Vec::new(),
        outputs: vec!["video".into()],
        parameters: Vec::new(),
        max_output_tokens: 0,
        price: Price::Video(vec![("duration_seconds".into(), 60_000_000_000)]),
        durations: vec![5, 10],
        resolutions: Vec::new(),
        tasks: Vec::new(),
        required_inputs: Vec::new(),
    };

    for seconds in [0, 7] {
        let request = VideoRequest {
            prompt: "steam",
            seconds,
            resolution: "720p",
            aspect_ratio: None,
            task: None,
            first_frame_png: None,
            last_frame_png: None,
            source: None,
        };
        let reserved = ledger.reserve_for("task", "project", &model, request, None);

        assert!(matches!(reserved, Err(LedgerError::NoPrice)));
    }
}

// Money the person adds is for the one place that stopped, and the settings keep their number.
// GIVEN a budget file of the version before allowances, a task limit of $1 and $0.90 spent
// WHEN it is opened again and the person adds $1 to that task
// THEN the old record still counts, and $0.60 more passes for this task
// AND another task has $1, and the limit of the settings is $1
#[test]
fn added_money_is_for_one_task_and_the_limits_stay() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    ledger
        .set_limits_chosen_by_the_person(limits(DOLLAR))
        .unwrap();
    ledger.record_agent_cost("task", "project", "agent", 900_000);
    drop(ledger);
    rusqlite::Connection::open(folder.0.join("budget.db"))
        .unwrap()
        .execute_batch("DROP TABLE allowances; PRAGMA user_version = 1")
        .unwrap();

    let ledger = folder.ledger();
    assert!(ledger.reserve(charge("a/model", 600_000), None).is_err());
    ledger
        .add_allowance_chosen_by_the_person(Scope::Task, "task", "project", DOLLAR)
        .unwrap();

    drop(ledger.reserve(charge("a/model", 600_000), None).unwrap());
    assert_eq!(ledger.task_limit("task").unwrap(), Some(2 * DOLLAR));
    assert_eq!(ledger.task_limit("other").unwrap(), Some(DOLLAR));
    assert_eq!(ledger.limits().unwrap(), limits(DOLLAR));
}
