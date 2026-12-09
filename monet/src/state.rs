use std::{
    any::{Any, TypeId, type_name},
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
};

#[derive(Default)]
pub(crate) struct IdHasher(u64);

impl Hasher for IdHasher {
    fn write(&mut self, bytes: &[u8]) {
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

#[derive(Default)]
pub struct State {
    slots: HashMap<TypeId, Slot, BuildHasherDefault<IdHasher>>,
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    #[expect(
        clippy::should_implement_trait,
        reason = "a builder method, not `std::ops::Add`"
    )]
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

    pub fn merge(mut self, other: State) -> Self {
        let mut twice: Vec<&str> = other
            .slots
            .iter()
            .filter(|(id, _)| self.slots.contains_key(id))
            .map(|(_, slot)| slot.name)
            .collect();
        if !twice.is_empty() {
            twice.sort_unstable();
            panic!(
                "cannot merge 2 sets of State: both have a state of type {}; give one of them its \
                 own newtype",
                twice.join(", ")
            );
        }
        self.slots.extend(other.slots);
        self
    }

    pub fn get<T: 'static>(&self) -> Option<&T> {
        // `&State` in a handler is the whole state, so the state also finds itself.
        (self as &dyn Any).downcast_ref().or_else(|| {
            self.slots
                .get(&TypeId::of::<T>())
                .and_then(|slot| slot.value.downcast_ref())
        })
    }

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
        self.get::<T>().is_some()
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Whether `get` finds a state of this type, which it always does for `State` itself.
    pub(crate) fn contains_id(&self, id: TypeId) -> bool {
        id == TypeId::of::<State>() || self.slots.contains_key(&id)
    }

    pub(crate) fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.slots.values().map(|slot| slot.name).collect();
        names.sort_unstable();
        names
    }

    pub(crate) fn provided(&self) -> Vec<(TypeId, &'static str)> {
        self.slots
            .iter()
            .map(|(id, slot)| (*id, slot.name))
            .collect()
    }
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StateType {
    pub(crate) id: TypeId,
    pub(crate) name: &'static str,
}

impl StateType {
    pub fn of<T: 'static>() -> Self {
        Self {
            id: TypeId::of::<T>(),
            name: type_name::<T>(),
        }
    }
}
