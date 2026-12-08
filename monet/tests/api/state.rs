use monet::States;

struct Config(&'static str);
struct Auth(u32);
struct Blog(u32);

#[test]
fn merge_adds_all_the_states_of_the_other_set() {
    let auth = States::new().add(Auth(1));
    let blog = States::new().add(Blog(2));

    let states = States::new().add(Config("app")).merge(auth).merge(blog);

    assert_eq!(states.len(), 3);
    assert_eq!(states.expect::<Config>().0, "app");
    assert_eq!(states.expect::<Auth>().0, 1);
    assert_eq!(states.expect::<Blog>().0, 2);
}

#[test]
fn merge_with_an_empty_set_changes_nothing() {
    let states = States::new().add(Auth(1)).merge(States::new());
    assert_eq!(states.len(), 1);

    let states = States::new().merge(States::new().add(Auth(1)));
    assert_eq!(states.expect::<Auth>().0, 1);
}

#[test]
fn merge_panics_and_lists_every_type_in_both_sets() {
    let left = States::new().add(Auth(1)).add(Blog(1)).add(Config("a"));
    let right = States::new().add(Blog(2)).add(Auth(2));

    let panic =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| left.merge(right))).unwrap_err();
    let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();

    assert!(message.contains("cannot merge"), "{message}");
    assert!(
        message.contains("Auth") && message.contains("Blog"),
        "{message}"
    );
    assert!(!message.contains("Config"), "{message}");
}

#[test]
#[should_panic(expected = "was added twice")]
fn add_panics_for_a_type_added_twice() {
    let _ = States::new().add(Auth(1)).add(Auth(2));
}
