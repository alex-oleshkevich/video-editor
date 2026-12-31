#![allow(clippy::unwrap_used)]

mod support;

use std::fs::File;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use editor_agent::{
    Confirmation, Grouping, Hold, Ledger, LedgerError, Limits, Model, PaidRequest as _, Price,
    Reservation, Scope, SoundRequest, Submission, VideoRequest, Work,
};
use support::{Answer, DOLLAR, Folder, Server, charge, limits, set_limits};

// A call that waits for a held file lasts at least this long: the ledger's busy timeout.
const FILE_WAIT: Duration = Duration::from_secs(5);
const SHORT_WAIT: Duration = Duration::from_secs(1);
const PICO_PER_SECOND: u64 = 60_000_000_000;
const CLIP_SECONDS: u32 = 5;
const CLIP_PRICE: i64 = 300_000;
const ESTIMATE: i64 = 100_000;

// Two calls cannot both take the last money.
// GIVEN a task limit of $1.00 and two connections to one budget file
// WHEN both reserve $0.60 at the same time
// THEN exactly one gets the money
// AND the other is told that the limit does not leave enough
#[test]
fn two_parallel_reservations_cannot_both_take_the_last_money() {
    let folder = Folder::new();
    let (first, second) = (folder.ledger(), folder.ledger());
    set_limits(&first, limits(DOLLAR)).unwrap();

    for round in 0..20 {
        let task = format!("task {round}");
        let taken = std::thread::scope(|scope| {
            let reserve = |ledger: editor_agent::Ledger| {
                let mut charge = charge("a/model", 600_000);
                charge.task_id = task.clone();
                scope.spawn(move || ledger.reserve(charge, None))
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

// A quit before a call was sent leaves nothing spent.
// GIVEN a task limit of $1.00 and a reservation of $0.60 that was never sent
// WHEN the app quits and at the next start looks for unanswered payments
// THEN there is none
// AND $1.00 is left
#[test]
fn a_reservation_never_sent_is_given_back_at_the_next_start() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(DOLLAR)).unwrap();
    drop(ledger.reserve(charge("a/model", 600_000), None).unwrap());
    drop(ledger);

    let ledger = folder.ledger();

    assert_eq!(ledger.unanswered_payment().unwrap(), None);
    assert_eq!(left(&ledger), DOLLAR);
}

// A second copy of the app never gives back what a running one holds.
// GIVEN a task limit of $1.00 and a reservation of $0.60 that one copy still holds
// WHEN a second copy looks for unanswered payments and reserves $0.60
// THEN it is refused and $0.40 is left
#[test]
fn a_reservation_of_a_running_copy_is_not_given_back() {
    let folder = Folder::new();
    let (running, second) = (folder.ledger(), folder.ledger());
    set_limits(&running, limits(DOLLAR)).unwrap();
    let _held = running.reserve(charge("a/model", 600_000), None).unwrap();

    assert_eq!(second.unanswered_payment().unwrap(), None);
    let refused = second.reserve(charge("a/model", 600_000), None);

    assert!(matches!(refused, Err(LedgerError::OverLimit { .. })));
    assert_eq!(left(&second), 400_000);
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
    set_limits(
        &ledger,
        Limits {
            task: Some(2 * DOLLAR),
            project: Some(5 * DOLLAR),
            month: Some(DOLLAR),
            confirm_above: Some(500_000),
        },
    )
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
    reservation.settle(1_100_000, Some(1)).unwrap();

    assert_eq!(ledger.spent_this_month().unwrap(), 1_100_000);
}

// Only a price that reads higher stops the spending.
// GIVEN a call reserved at $0.347520, shown as $0.35
// WHEN it costs $0.35
// THEN the exact cost is written and the next call passes
// AND after a call that costs a cent more the next one is refused
#[test]
fn a_price_above_the_estimate_is_questioned_only_when_it_reads_higher() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(10 * DOLLAR)).unwrap();
    let reserve = || ledger.reserve(charge("a/model", 347_520), None);

    reserve().unwrap().settle(350_000, Some(1)).unwrap();

    assert_eq!(ledger.spent_this_month().unwrap(), 350_000);
    reserve().unwrap().settle(350_001, Some(1)).unwrap();
    assert!(matches!(reserve(), Err(LedgerError::CostIncreased { .. })));
}

// Questions off lifts the price threshold and no limit.
// GIVEN a task limit of $1.00 and a question above $0.50
// WHEN the person turned questions off and a call of $0.70 is reserved
// THEN it passes without a yes
// AND a call of $0.300001, over what is left, is refused
// AND once the switch is on again, a call of $0.200000, below the question, needs the yes
// AND so it does when there is no question above any price
#[test]
fn without_questions_the_limit_still_holds() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    let mut with_threshold = limits(DOLLAR);
    with_threshold.confirm_above = Some(500_000);
    set_limits(&ledger, with_threshold).unwrap();
    let mut off = Confirmation::questions_turned_off("task", || true);

    let _held = ledger
        .reserve(charge("a/model", 700_000), Some(&mut off))
        .unwrap();

    assert!(matches!(
        ledger.reserve(charge("a/model", 300_001), Some(&mut off)),
        Err(LedgerError::OverLimit { .. })
    ));

    with_threshold.task = Some(10 * DOLLAR);
    for threshold in [Some(500_000), None] {
        with_threshold.confirm_above = threshold;
        set_limits(&ledger, with_threshold).unwrap();
        let mut on_again = Confirmation::questions_turned_off("task", || false);
        assert!(matches!(
            ledger.reserve(charge("a/model", 200_000), Some(&mut on_again)),
            Err(LedgerError::NeedsConfirmation { .. })
        ));
    }
}

// Small overruns stop only their own task, once they add up to $0.10.
// GIVEN questions turned off
// WHEN the overruns of one task are $0.09 and then $0.099999
// THEN its next call passes
// AND at $0.10 it is refused, while another task goes on
// AND after the person accepts, the count starts again
#[test]
fn overruns_without_questions_stop_one_task_at_ten_cents() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(10 * DOLLAR)).unwrap();

    overrun(&ledger, 90_000);
    overrun(&ledger, 9_999);
    overrun(&ledger, 1);

    let Err(LedgerError::CostIncreased { call_id, cost, .. }) = reserve_unasked(&ledger, "task")
    else {
        panic!("ten cents of overruns did not stop the task");
    };
    reserve_unasked(&ledger, "other").unwrap().release();
    ledger
        .accept_cost_chosen_by_the_person(&call_id, cost)
        .unwrap();
    overrun(&ledger, 99_999);
    reserve_unasked(&ledger, "task").unwrap().release();
}

// What was spent over the estimate without questions stops nothing once they are on again.
// GIVEN an overrun of $0.09 while questions were off
// WHEN the person turns them on and a call is reserved
// THEN it passes
// AND one overrun of that call stops the next one, as always
#[test]
fn old_overruns_do_not_stop_when_questions_are_on_again() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(10 * DOLLAR)).unwrap();
    overrun(&ledger, 90_000);
    let asked = || ledger.reserve(charge("a/model", ESTIMATE), None);

    asked().unwrap().settle(ESTIMATE + 10_000, Some(1)).unwrap();

    assert!(matches!(asked(), Err(LedgerError::CostIncreased { .. })));
}

// The person accepts the sum they saw, and no more.
// GIVEN a card for $0.10 of overruns
// AND another overrun of $0.01 after it
// WHEN the person accepts what the card showed
// THEN the task stays stopped, and the new sum is shown
// AND accepting that sum lets it go on
#[test]
fn accepting_takes_only_the_sum_that_was_shown() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(10 * DOLLAR)).unwrap();
    let shown = || match reserve_unasked(&ledger, "task") {
        Err(LedgerError::CostIncreased { call_id, cost, .. }) => (call_id, cost),
        _ => panic!("the task is not stopped"),
    };
    let held = reserve_unasked(&ledger, "task").unwrap();
    overrun(&ledger, 100_000);
    let (call_id, cost) = shown();
    held.settle(ESTIMATE + 10_000, Some(1)).unwrap();

    ledger
        .accept_cost_chosen_by_the_person(&call_id, cost)
        .unwrap();

    let (call_id, new_cost) = shown();
    assert_eq!(new_cost, cost + ESTIMATE + 10_000);
    ledger
        .accept_cost_chosen_by_the_person(&call_id, new_cost)
        .unwrap();
    reserve_unasked(&ledger, "task").unwrap().release();
}

// What an outside agent reports is its cost so far, not an estimate that a charge went over.
// GIVEN an agent that reported $0.10 for a task
// WHEN it reports $0.30
// THEN a paid call is not stopped
#[test]
fn a_growing_report_of_an_outside_agent_stops_nothing() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(10 * DOLLAR)).unwrap();

    ledger.record_agent_cost("task", "project", "agent", 100_000);
    ledger.record_agent_cost("task", "project", "agent", 300_000);

    assert_eq!(ledger.spent_on_task("task").unwrap(), 300_000);
    ledger
        .reserve(charge("a/model", ESTIMATE), None)
        .unwrap()
        .release();
}

fn reserve_unasked(ledger: &Ledger, task_id: &str) -> Result<Reservation, LedgerError> {
    let mut charge = charge("a/model", ESTIMATE);
    charge.task_id = task_id.to_owned();
    ledger.reserve(
        charge,
        Some(&mut Confirmation::questions_turned_off(task_id, || true)),
    )
}

fn overrun(ledger: &Ledger, micro_dollars: i64) {
    reserve_unasked(ledger, "task")
        .unwrap()
        .settle(ESTIMATE + micro_dollars, Some(1))
        .unwrap();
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
    set_limits(&ledger, limits).unwrap();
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
// GIVEN a budget file with schema version 5
// WHEN the app opens it
// THEN it is refused
#[test]
fn a_budget_file_of_a_newer_version_is_refused() {
    let folder = Folder::new();
    let file = folder.0.join("budget.db");
    rusqlite::Connection::open(&file)
        .unwrap()
        .pragma_update(None, "user_version", 5)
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
    reservation.settle(200_000, None).unwrap();
    let settling = started.elapsed();
    let closing = thread::spawn(move || drop(ledger));
    thread::sleep(Duration::from_millis(300));
    other.execute_batch("COMMIT").unwrap();
    closing.join().unwrap();

    assert!(settling < FILE_WAIT, "{settling:?}");
    assert_eq!(folder.ledger().spent_this_month().unwrap(), 200_000);
}

// A known cost survives while the main budget file is busy.
// GIVEN a $0.50 reservation and an exclusive writer on the budget database
// WHEN a $1 cost arrives and a second ledger opens
// THEN that ledger can read the durable cost before the main writer releases
#[test]
fn a_busy_budget_keeps_the_provider_receipt_on_disk() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    let reservation = ledger.reserve(charge("a/model", 500_000), None).unwrap();
    let call_id = reservation.call_id().to_owned();
    let writer = rusqlite::Connection::open(folder.0.join("budget.db")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();

    reservation.settle(DOLLAR, None).unwrap();
    let second = folder.ledger();
    assert_eq!(second.cost_of(&call_id).unwrap(), DOLLAR);
    assert_eq!(second.spent_this_month().unwrap(), DOLLAR);
    assert_eq!(second.spent_on_task("task").unwrap(), DOLLAR);
    assert_eq!(
        second.left("task", "project").unwrap(),
        Some((Scope::Task, DOLLAR))
    );
    let (_, _, rows) = second.budget_snapshot(Grouping::Work).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].micro_dollars, DOLLAR);
    assert!(!rows[0].is_estimate);
    writer.execute_batch("COMMIT").unwrap();
    assert_eq!(second.spent_this_month().unwrap(), DOLLAR);
}

// A call that waits to reserve does not hold up the receipt of another.
// GIVEN one ledger and another writer that holds the budget file
// WHEN a reservation waits for that writer
// AND the same ledger settles an earlier call
// THEN the settlement returns while the reservation still waits
// AND the reservation goes through when the writer lets go
#[test]
fn a_waiting_reservation_does_not_hold_up_a_receipt() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(DOLLAR)).unwrap();
    let earlier = ledger.reserve(charge("a/model", 300_000), None).unwrap();
    let writer = rusqlite::Connection::open(folder.0.join("budget.db")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();

    let waiting = ledger.clone();
    let reserved =
        thread::spawn(move || waiting.reserve(charge("a/model", 300_000), None).map(drop));
    thread::sleep(Duration::from_millis(200));
    let _ = earlier.settle(200_000, None);
    let is_still_waiting = !reserved.is_finished();

    writer.execute_batch("COMMIT").unwrap();
    reserved.join().unwrap().unwrap();
    assert!(is_still_waiting);
}

// A slow disk does not refuse a call while there is money.
// GIVEN another writer that holds the budget file for longer than a read waits
// WHEN a reservation is made
// THEN it goes through when the writer lets go
#[test]
fn a_reservation_waits_out_a_slow_writer() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(DOLLAR)).unwrap();
    let writer = rusqlite::Connection::open(folder.0.join("budget.db")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();

    let reserved =
        thread::spawn(move || ledger.reserve(charge("a/model", 300_000), None).map(drop));
    thread::sleep(Duration::from_secs(6));
    writer.execute_batch("COMMIT").unwrap();

    reserved.join().unwrap().unwrap();
}

// A wait that runs out refuses the call: with no reservation nothing can be sent.
// GIVEN another writer that does not let go of the budget file
// WHEN a reservation is made
// THEN it is refused after the wait and nothing is counted
#[test]
fn a_reservation_whose_wait_runs_out_is_refused() {
    let folder = Folder::new();
    let ledger = folder.ledger().with_wait(SHORT_WAIT);
    set_limits(&ledger, limits(DOLLAR)).unwrap();
    let writer = rusqlite::Connection::open(folder.0.join("budget.db")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();

    let refused = ledger.reserve(charge("a/model", 300_000), None);
    writer.execute_batch("ROLLBACK").unwrap();

    assert!(refused.is_err());
    assert_eq!(left(&ledger), DOLLAR);
}

// Two copies of the app never undo each other's limits.
// GIVEN two copies that read the same limits
// WHEN each edits another limit, and then the old one raises a limit that the other changed
// THEN both edits stay
// AND the stale raise is refused
#[test]
fn edits_keep_other_limits_and_reject_a_stale_raise() {
    let folder = Folder::new();
    let first = folder.ledger();
    let second = folder.ledger();
    let before = first.limits().unwrap();
    let lowered = Limits {
        task: Some(DOLLAR / 2),
        ..before
    };
    first
        .edit_limits_chosen_by_the_person(before, lowered)
        .unwrap();
    second
        .edit_limits_chosen_by_the_person(
            before,
            Limits {
                project: Some(DOLLAR),
                ..before
            },
        )
        .unwrap();
    assert!(matches!(
        second.edit_limits_chosen_by_the_person(
            before,
            Limits {
                task: Some(3 * DOLLAR),
                ..before
            }
        ),
        Err(LedgerError::LimitsChanged)
    ));
    assert_eq!(
        folder.ledger().limits().unwrap(),
        Limits {
            project: Some(DOLLAR),
            ..lowered
        }
    );
}

// Two cards for the same shortfall cannot add twice.
// GIVEN a monthly limit of $0.10 and two refused $0.50 requests
// WHEN the first card adds $1, is used again, and the second card is used
// THEN only $1 of allowance exists for the refusal's month
#[test]
fn each_card_adds_once_and_only_while_it_is_needed() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(
        &ledger,
        Limits {
            task: None,
            project: None,
            month: Some(100_000),
            confirm_above: None,
        },
    )
    .unwrap();
    let month = ledger.current_month().unwrap();
    let offer = || match ledger.reserve(charge("a/model", 500_000), None) {
        Err(LedgerError::OverLimit { offer, .. }) => offer,
        _ => panic!("a budget card must be offered"),
    };
    let first = offer();
    let second = offer();

    for offer in [&first, &first, &second] {
        ledger
            .accept_allowance_chosen_by_the_person(offer, DOLLAR)
            .unwrap();
    }

    let connection = rusqlite::Connection::open(folder.0.join("budget.db")).unwrap();
    let result: (String, i64) = connection
        .query_row(
            "SELECT key, SUM(amount) FROM allowances WHERE scope = 'month'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(result, (month, DOLLAR));
}

// A length the model cannot make has no price, so it cannot pass a limit of nothing.
// GIVEN a video model that lists 5 and 10 seconds, and a task limit of $0
// WHEN videos of 0 and of 7 seconds are asked for
// THEN both are refused for having no price
#[test]
fn a_length_the_model_does_not_list_has_no_price() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(0)).unwrap();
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
        frame_images: Vec::new(),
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
    set_limits(&ledger, limits(DOLLAR)).unwrap();
    ledger.record_agent_cost("task", "project", "agent", 900_000);
    drop(ledger);
    rusqlite::Connection::open(folder.0.join("budget.db"))
        .unwrap()
        .execute_batch(
            "DROP TABLE used_allowances; DROP TABLE allowances;
             ALTER TABLE calls DROP COLUMN refused; ALTER TABLE calls DROP COLUMN accepted_cost;
             PRAGMA user_version = 1",
        )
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

// A late report of an outside agent does not lower what a task cost.
// GIVEN a task that an outside agent reported at $0.90
// WHEN an older report of $0.40 lands after it
// THEN the task still counts $0.90
#[test]
fn a_late_report_of_an_outside_agent_does_not_lower_the_cost() {
    let folder = Folder::new();
    let ledger = folder.ledger();

    ledger.record_agent_cost("task", "project", "agent", 900_000);
    ledger.record_agent_cost("task", "project", "agent", 400_000);

    assert_eq!(ledger.spent_on_task("task").unwrap(), 900_000);
}

// A voiceover is held by the length of its text, and every other sound at the most there is.
// GIVEN a sound model at $0.15 a minute
// WHEN a voiceover of 40 characters is priced, alone and with stated lengths of 1 s, 20 s and 10 min
// AND a sound without quoted words and a noise that quotes a film are priced, each stated as 1 s
// THEN the voiceover is held for 15 s, a stated length only raises that, and never above 6 min
// AND the other sounds are held for the 6 min the model can return
#[test]
fn only_a_voiceover_is_held_below_the_longest_sound() {
    let model = Model {
        price: Price::AudioSecond(2_500_000_000),
        ..video_model()
    };
    let held = |prompt, seconds| model.estimate(SoundRequest { prompt, seconds }.usage());

    let voiceover = "Say warmly: \"Fresh coffee every morning\"";
    assert_eq!(held(voiceover, None), Some(37_500));
    assert_eq!(held(voiceover, Some(1)), Some(37_500));
    assert_eq!(held(voiceover, Some(20)), Some(100_000));
    assert_eq!(held(voiceover, Some(600)), Some(900_000));
    assert_eq!(held("Rain on a tin roof", Some(1)), Some(900_000));
    let noise = "A slam like in \"The Shining\"";
    assert_eq!(held(noise, Some(1)), Some(900_000));
}

fn video_model() -> Model {
    Model {
        model_id: "a/video".into(),
        name: "Video".into(),
        inputs: Vec::new(),
        outputs: vec!["video".into()],
        parameters: Vec::new(),
        max_output_tokens: 0,
        price: Price::Video(vec![("duration_seconds".into(), PICO_PER_SECOND)]),
        durations: Vec::new(),
        resolutions: Vec::new(),
        tasks: Vec::new(),
        required_inputs: Vec::new(),
        frame_images: Vec::new(),
    }
}

fn clip() -> VideoRequest<'static> {
    VideoRequest {
        prompt: "steam",
        seconds: CLIP_SECONDS,
        resolution: "720p",
        aspect_ratio: None,
        task: None,
        first_frame_png: None,
        last_frame_png: None,
        source: None,
    }
}

fn hold(
    ledger: &Ledger,
    count: u32,
    yes: Option<&mut Confirmation>,
) -> Result<Vec<Hold>, LedgerError> {
    ledger.hold("task", "project", &video_model(), &clip(), count, yes)
}

fn left(ledger: &Ledger) -> i64 {
    ledger.left("task", "project").unwrap().unwrap().1
}

// Variants are paid for together or not at all.
// GIVEN clips of $0.30, a task limit of $0.50 and later of $1.00 with a question above $0.50
// WHEN two are held at once
// THEN the small limit refuses both and nothing is held
// AND the person is asked for the sum, and after a yes both are held
#[test]
fn variants_are_held_all_or_none() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(500_000)).unwrap();
    assert!(matches!(
        hold(&ledger, 2, None),
        Err(LedgerError::OverLimit {
            estimate_micro_dollars: 600_000,
            ..
        })
    ));
    assert_eq!(left(&ledger), 500_000);

    let mut limits = limits(DOLLAR);
    limits.confirm_above = Some(500_000);
    set_limits(&ledger, limits).unwrap();
    assert!(matches!(
        hold(&ledger, 2, None),
        Err(LedgerError::NeedsConfirmation {
            estimate_micro_dollars: 600_000,
            ..
        })
    ));
    assert_eq!(left(&ledger), DOLLAR);

    let mut yes = Confirmation::given_by_the_person("task", 600_000);
    let holds = hold(&ledger, 2, Some(&mut yes)).unwrap();

    assert_eq!(holds.len(), 2);
    assert_eq!(left(&ledger), DOLLAR - 2 * CLIP_PRICE);
}

// Only a variant that may have been sent keeps its money.
// GIVEN three held clips
// WHEN one is given up, one is left by a quit before it was sent, and one is sent with no answer
// THEN the first two give their money back and the sent one stays counted
#[tokio::test(flavor = "multi_thread")]
async fn a_variant_never_sent_gives_its_money_back() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(DOLLAR)).unwrap();
    let mut holds = hold(&ledger, 3, None).unwrap().into_iter();
    let mut take = || {
        let next = holds.next().unwrap();
        next.take(&video_model(), clip()).unwrap()
    };
    let (quit, sent) = (take(), take());

    drop(holds);
    let started = Instant::now();
    while left(&ledger) != DOLLAR - 2 * CLIP_PRICE {
        assert!(started.elapsed() < FILE_WAIT);
        thread::sleep(Duration::from_millis(10));
    }

    let sent_id = sent.call_id().to_owned();
    let server = Server::start(|_, _| Answer::Status(500));
    let request = sent.checked(Submission::default(), now());
    let to = folder.0.join("clip.mp4");
    assert!(server.client().video(request, &to).await.is_err());
    drop(quit);

    let reopened = folder.ledger();
    assert_eq!(
        reopened.unanswered_payment().unwrap(),
        Some((sent_id, CLIP_PRICE))
    );
    assert_eq!(left(&reopened), DOLLAR - CLIP_PRICE);
}

// A check of earlier payments that runs at the same time does not refuse a call.
// GIVEN another check that holds its lock for a moment
// WHEN a reservation is made meanwhile
// THEN it gets the money
#[test]
fn a_reservation_waits_for_another_scan() {
    let folder = Folder::new();
    let ledger = folder.ledger();
    set_limits(&ledger, limits(DOLLAR)).unwrap();
    let scan = File::create(folder.0.join("budget.db.payment-lookup.lock")).unwrap();
    scan.lock().unwrap();

    let reserved =
        thread::spawn(move || ledger.reserve(charge("a/model", 300_000), None).map(drop));
    thread::sleep(Duration::from_millis(600));
    scan.unlock().unwrap();

    reserved.join().unwrap().unwrap();
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
