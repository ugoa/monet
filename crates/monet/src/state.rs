//! The states of an application.
//!
//! A *state* is a value that handlers share, such as a counter, a configuration or a connection
//! pool. A [`StateSet`] is the collection of the states of one worker: a flat collection of values
//! of different types, with at most one state of each type.
//!
//! Each worker builds its own [`StateSet`] in the server factory. A handler, middleware or
//! background job then asks for the states it needs by type, for example `async fn(&AuthState)`.
//! The states are independent of each other: there is no root struct and no hierarchy.

use std::{
    any::{Any, TypeId, type_name},
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
};

/// A hasher for `TypeId` keys. A `TypeId` is already a hash, so it is used as it is.
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn write(&mut self, bytes: &[u8]) {
        // `TypeId` hashes itself with `write_u64`; this is only a safe fallback.
        for byte in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*byte);
        }
    }

    #[inline]
    fn write_u64(&mut self, id: u64) {
        self.0 = id;
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

struct Slot {
    name: &'static str,
    value: Box<dyn Any>,
}

/// The states of one worker, found by type.
///
/// ```ignore
/// let states = StateSet::new()
///     .add(AuthState::default())
///     .add(VisitState::default())
///     .add(Config { greeting: "hello" });
/// ```
///
/// A type may be added only once. To hold two values of the same type, wrap each in its own
/// newtype. A state may be `!Send`: the value is built on the worker that uses it. Mutate a state
/// through `Cell`/`RefCell` fields, because a handler only gets `&T`.
///
/// A lookup costs about 2 ns: one hash probe and a type check.
#[derive(Default)]
pub struct StateSet {
    slots: HashMap<TypeId, Slot, BuildHasherDefault<IdHasher>>,
}

impl StateSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a state.
    ///
    /// # Panics
    ///
    /// If a state of the same type was added before. Give one of them its own newtype.
    pub fn add<T: 'static>(mut self, value: T) -> Self {
        let name = type_name::<T>();
        let slot = Slot {
            name,
            value: Box::new(value),
        };
        if self.slots.insert(TypeId::of::<T>(), slot).is_some() {
            panic!("the state `{name}` was added twice: give one of them its own newtype");
        }
        self
    }

    /// Add all the states of `other`.
    ///
    /// This lets each part of an app build its own states where it is defined, and the app
    /// combine them:
    ///
    /// ```ignore
    /// fn auth_states() -> StateSet {
    ///     StateSet::new().add(AuthState::default()).add(Sessions::default())
    /// }
    ///
    /// let states = StateSet::new()
    ///     .add(Config::load())
    ///     .merge(auth_states())
    ///     .merge(blog_states());
    /// ```
    ///
    /// # Panics
    ///
    /// If both sets have a state of the same type, as [`add`](Self::add) does. The message lists
    /// every such type.
    pub fn merge(mut self, other: StateSet) -> Self {
        let mut twice: Vec<&str> = other
            .slots
            .iter()
            .filter(|(id, _)| self.slots.contains_key(id))
            .map(|(_, slot)| slot.name)
            .collect();
        if !twice.is_empty() {
            twice.sort_unstable();
            panic!(
                "cannot merge the states: both have a state of type {}; give one of them its own \
                 newtype",
                twice.join(", ")
            );
        }
        self.slots.extend(other.slots);
        self
    }

    /// The state of type `T`, if there is one.
    pub fn get<T: 'static>(&self) -> Option<&T> {
        self.slots
            .get(&TypeId::of::<T>())
            .and_then(|slot| slot.value.downcast_ref())
    }

    /// The state of type `T`.
    ///
    /// # Panics
    ///
    /// If there is no state of type `T`. The server checks the needs of all handlers and
    /// middlewares before it starts, so this can only happen for a state that code asks for at
    /// run time, for example a middleware type that calls `get` itself.
    pub fn expect<T: 'static>(&self) -> &T {
        self.get::<T>().unwrap_or_else(|| {
            panic!(
                "no state of type `{}`; this worker has: {}",
                type_name::<T>(),
                self.names().join(", ")
            )
        })
    }

    pub fn contains<T: 'static>(&self) -> bool {
        self.contains_id(TypeId::of::<T>())
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub(crate) fn contains_id(&self, id: TypeId) -> bool {
        self.slots.contains_key(&id)
    }

    /// The type names of all states, sorted, for messages.
    pub(crate) fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.slots.values().map(|slot| slot.name).collect();
        names.sort_unstable();
        names
    }

    /// The type ids and names of all states.
    pub(crate) fn provided(&self) -> Vec<(TypeId, &'static str)> {
        self.slots
            .iter()
            .map(|(id, slot)| (*id, slot.name))
            .collect()
    }
}

impl std::fmt::Debug for StateSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

/// A state that a handler or middleware needs. The server checks all of them at startup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StateMetadata {
    pub(crate) id: TypeId,
    pub(crate) name: &'static str,
}

impl StateMetadata {
    pub fn of<T: 'static>() -> Self {
        Self {
            id: TypeId::of::<T>(),
            name: type_name::<T>(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Config(&'static str);
    struct Auth(u32);
    struct Blog(u32);

    #[test]
    fn merge_adds_all_the_states_of_the_other_set() {
        let auth = StateSet::new().add(Auth(1));
        let blog = StateSet::new().add(Blog(2));

        let states = StateSet::new().add(Config("app")).merge(auth).merge(blog);

        assert_eq!(states.len(), 3);
        assert_eq!(states.expect::<Config>().0, "app");
        assert_eq!(states.expect::<Auth>().0, 1);
        assert_eq!(states.expect::<Blog>().0, 2);
    }

    #[test]
    fn merge_with_an_empty_set_changes_nothing() {
        let states = StateSet::new().add(Auth(1)).merge(StateSet::new());
        assert_eq!(states.len(), 1);

        let states = StateSet::new().merge(StateSet::new().add(Auth(1)));
        assert_eq!(states.expect::<Auth>().0, 1);
    }

    #[test]
    fn merge_panics_and_lists_every_type_in_both_sets() {
        let left = StateSet::new().add(Auth(1)).add(Blog(1)).add(Config("a"));
        let right = StateSet::new().add(Blog(2)).add(Auth(2));

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| left.merge(right)))
            .unwrap_err();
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
        let _ = StateSet::new().add(Auth(1)).add(Auth(2));
    }
}
