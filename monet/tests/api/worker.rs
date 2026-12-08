use std::{cell::Cell, panic::AssertUnwindSafe};

use monet::{Router, State, Worker, test_util::TestClient};

struct Counter(Cell<u32>);
struct Label(&'static str);

fn client(state: State) -> TestClient {
    TestClient::new((Router::new(), state))
}

#[test]
fn task_borrows_the_state_and_can_queue_another_task() {
    monet::block_on(async {
        let client = client(State::new().add(Counter(Cell::new(0))));
        let worker = client.state().expect::<Worker>();
        let who = String::from("alice");

        worker.spawn(async move |counter: &Counter, worker: &Worker| {
            assert_eq!(who, "alice");
            counter.0.set(counter.0.get() + 1);

            worker.spawn(async |counter: &Counter| counter.0.set(counter.0.get() + 10));
        });

        client.run_tasks().await;
        assert_eq!(client.state().expect::<Counter>().0.get(), 11);
    });
}

#[test]
fn a_task_can_use_any_of_the_states() {
    monet::block_on(async {
        let client = client(State::new().add(Counter(Cell::new(0))).add(Label("monet")));
        let worker = client.state().expect::<Worker>();

        worker.spawn(async |label: &Label| assert_eq!(label.0, "monet"));
        worker.spawn(async |counter: &Counter| counter.0.set(5));

        client.run_tasks().await;
        assert_eq!(client.state().expect::<Counter>().0.get(), 5);
    });
}

#[test]
fn a_panicking_task_is_dropped_and_does_not_stop_the_loop() {
    monet::block_on(async {
        let client = client(State::new().add(Counter(Cell::new(0))));
        let worker = client.state().expect::<Worker>();

        worker.spawn(async |_: &Counter| panic!("boom, on purpose"));
        worker.spawn(async |counter: &Counter| counter.0.set(7));

        client.run_tasks().await;
        assert_eq!(client.state().expect::<Counter>().0.get(), 7);
    });
}

#[test]
#[should_panic(expected = "has no state of type")]
fn a_task_panics_for_a_missing_state() {
    let client = client(State::new().add(Counter(Cell::new(0))));
    let worker = client.state().expect::<Worker>();
    worker.spawn(async |_: &Label| {});
}

#[test]
fn the_panic_for_missing_states_lists_all_of_them() {
    struct First;
    struct Second;
    let client = client(State::new().add(Counter(Cell::new(0))));
    let worker = client.state().expect::<Worker>();

    let panic = std::panic::catch_unwind(AssertUnwindSafe(|| {
        worker.spawn(async |_: &Counter, _: &First, _: &Second| {});
    }))
    .unwrap_err();
    let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();

    assert!(
        message.contains("First") && message.contains("Second"),
        "{message}"
    );
    assert!(
        message.contains("it has:") && message.contains("Counter"),
        "{message}"
    );
}

#[test]
fn a_task_can_take_the_whole_state() {
    monet::block_on(async {
        let client = client(State::new().add(Counter(Cell::new(0))));
        let worker = client.state().expect::<Worker>();

        worker.spawn(async |state: &State| state.expect::<Counter>().0.set(3));

        client.run_tasks().await;
        assert_eq!(client.state().expect::<Counter>().0.get(), 3);
    });
}

struct Third(Cell<u32>);
struct Fourth(Cell<u32>);

#[test]
fn tasks_take_none_to_four_states_and_overlap_on_the_same_state() {
    monet::block_on(async {
        let client = client(
            State::new()
                .add(Counter(Cell::new(0)))
                .add(Label("monet"))
                .add(Third(Cell::new(0)))
                .add(Fourth(Cell::new(0))),
        );
        let worker = client.state().expect::<Worker>();

        worker.spawn(async {});
        worker.spawn(async || {});
        worker.spawn(async |c: &Counter| c.0.set(c.0.get() + 1));
        worker.spawn(async |c: &Counter, l: &Label| {
            monet::rt::time::sleep(std::time::Duration::from_millis(2)).await;
            c.0.set(c.0.get() + l.0.len() as u32);
        });
        worker.spawn(async |l: &Label, t: &Third| {
            monet::rt::time::sleep(std::time::Duration::from_millis(2)).await;
            t.0.set(l.0.len() as u32);
        });
        worker.spawn(async |l: &Label, t: &Third, f: &Fourth| {
            let _ = t;
            f.0.set(l.0.len() as u32 + 7);
        });
        worker.spawn(async |c: &Counter, l: &Label, t: &Third, f: &Fourth| {
            let _ = (l, t, f);
            c.0.set(c.0.get() + 100);
        });

        client.run_tasks().await;

        assert_eq!(client.state().expect::<Counter>().0.get(), 106);
        assert_eq!(client.state().expect::<Third>().0.get(), 5);
        assert_eq!(client.state().expect::<Fourth>().0.get(), 12);
    });
}

macro_rules! numbered_states {
    ($($name:ident),+) => { $(struct $name(Cell<u32>);)+ };
}
#[rustfmt::skip]
numbered_states!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16, S17, S18, S19, S20, S21, S22, S23);

#[test]
fn a_task_can_take_23_states_in_any_order() {
    monet::block_on(async {
        let client = client(
            State::new()
                .add(S1(Cell::new(0)))
                .add(S2(Cell::new(0)))
                .add(S3(Cell::new(0)))
                .add(S4(Cell::new(0)))
                .add(S5(Cell::new(0)))
                .add(S6(Cell::new(0)))
                .add(S7(Cell::new(0)))
                .add(S8(Cell::new(0)))
                .add(S9(Cell::new(0)))
                .add(S10(Cell::new(0)))
                .add(S11(Cell::new(0)))
                .add(S12(Cell::new(0)))
                .add(S13(Cell::new(0)))
                .add(S14(Cell::new(0)))
                .add(S15(Cell::new(0)))
                .add(S16(Cell::new(0)))
                .add(S17(Cell::new(0)))
                .add(S18(Cell::new(0)))
                .add(S19(Cell::new(0)))
                .add(S20(Cell::new(0)))
                .add(S21(Cell::new(0)))
                .add(S22(Cell::new(0)))
                .add(S23(Cell::new(0))),
        );
        let worker = client.state().expect::<Worker>();

        worker.spawn(
            async |s23: &S23,
                   s22: &S22,
                   s21: &S21,
                   s20: &S20,
                   s19: &S19,
                   s18: &S18,
                   s17: &S17,
                   s16: &S16,
                   s15: &S15,
                   s14: &S14,
                   s13: &S13,
                   s12: &S12,
                   s11: &S11,
                   s10: &S10,
                   s9: &S9,
                   s8: &S8,
                   s7: &S7,
                   s6: &S6,
                   s5: &S5,
                   s4: &S4,
                   s3: &S3,
                   s2: &S2,
                   s1: &S1| {
                s1.0.set(1);
                s2.0.set(2);
                s3.0.set(3);
                s4.0.set(4);
                s5.0.set(5);
                s6.0.set(6);
                s7.0.set(7);
                s8.0.set(8);
                s9.0.set(9);
                s10.0.set(10);
                s11.0.set(11);
                s12.0.set(12);
                s13.0.set(13);
                s14.0.set(14);
                s15.0.set(15);
                s16.0.set(16);
                s17.0.set(17);
                s18.0.set(18);
                s19.0.set(19);
                s20.0.set(20);
                s21.0.set(21);
                s22.0.set(22);
                s23.0.set(23);
            },
        );

        client.run_tasks().await;

        let sum = client.state().expect::<S1>().0.get()
            + client.state().expect::<S2>().0.get()
            + client.state().expect::<S3>().0.get()
            + client.state().expect::<S4>().0.get()
            + client.state().expect::<S5>().0.get()
            + client.state().expect::<S6>().0.get()
            + client.state().expect::<S7>().0.get()
            + client.state().expect::<S8>().0.get()
            + client.state().expect::<S9>().0.get()
            + client.state().expect::<S10>().0.get()
            + client.state().expect::<S11>().0.get()
            + client.state().expect::<S12>().0.get()
            + client.state().expect::<S13>().0.get()
            + client.state().expect::<S14>().0.get()
            + client.state().expect::<S15>().0.get()
            + client.state().expect::<S16>().0.get()
            + client.state().expect::<S17>().0.get()
            + client.state().expect::<S18>().0.get()
            + client.state().expect::<S19>().0.get()
            + client.state().expect::<S20>().0.get()
            + client.state().expect::<S21>().0.get()
            + client.state().expect::<S22>().0.get()
            + client.state().expect::<S23>().0.get();
        assert_eq!(sum, 276);
    });
}
