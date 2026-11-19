//! Per-worker application state.
//!
//! [`States`] holds at most one value per type. Each worker builds its own in the server factory,
//! and handlers, middlewares and jobs borrow the ones they need by type, e.g. `async fn(&Config)`.

use std::{
    any::{Any, TypeId, type_name},
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
};

/// Hasher for `TypeId` keys, which are already hashes.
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

/// A worker's states, keyed by type.
///
/// ```ignore
/// let states = States::new().add(Config::load()).add(Visits::default());
/// ```
///
/// Each type may be added once; use newtypes for several values of one type. States may be `!Send`.
/// Handlers get `&T`, so mutate through `Cell` or `RefCell`.
#[derive(Default)]
pub struct States {
    slots: HashMap<TypeId, Slot, BuildHasherDefault<IdHasher>>,
}

impl States {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a state.
    ///
    /// # Panics
    ///
    /// If a state of the same type was already added.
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

    /// Adds all states of `other`, so each part of an app can define its own.
    ///
    /// ```ignore
    /// let states = States::new().add(Config::load()).merge(auth::states());
    /// ```
    ///
    /// # Panics
    ///
    /// If both have a state of the same type. The message lists every such type.
    pub fn merge(mut self, other: States) -> Self {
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

    /// Returns the state of type `T`, if any.
    pub fn get<T: 'static>(&self) -> Option<&T> {
        self.slots
            .get(&TypeId::of::<T>())
            .and_then(|slot| slot.value.downcast_ref())
    }

    /// Returns the state of type `T`.
    ///
    /// # Panics
    ///
    /// If there is none. Startup checks cover the states that handlers and middlewares declare, so
    /// this only happens for undeclared lookups.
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

    /// State type names, sorted.
    pub(crate) fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.slots.values().map(|slot| slot.name).collect();
        names.sort_unstable();
        names
    }

    /// State type ids and names.
    pub(crate) fn provided(&self) -> Vec<(TypeId, &'static str)> {
        self.slots
            .iter()
            .map(|(id, slot)| (*id, slot.name))
            .collect()
    }
}

impl std::fmt::Debug for States {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

/// A state that a handler or middleware needs, checked at startup.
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
        let _ = States::new().add(Auth(1)).add(Auth(2));
    }
}
