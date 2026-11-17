/// "This state has a `T` inside."
///
/// A handler or middleware can be written for just the part of the state that it needs, for
/// example `async fn(&AuthState)`. It then works in any router whose state `S` implements
/// `Has<AuthState>`: the router finds the part by type, and there is no projection closure to
/// write. `#[derive(monet::State)]` implements `Has<T>` for each field of your state struct.
///
/// ```ignore
/// #[derive(monet::State)]
/// struct AppState { auth: AuthState, visits: VisitState }
///
/// // A module is generic over the root state and needs only its own part:
/// fn auth_router<S: Has<AuthState> + 'static>() -> Router<S> {
///     Router::new().at("/login", get(login))       // async fn login(auth: &AuthState)
/// }
///
/// Router::new()
///     .at("/", get(home))
///     .nest("/auth", auth_router())
///     .wrap_by(count_visits)                       // async fn(Request, &VisitState, Chain)
/// ```
///
/// A middleware type can ask for its part with a bound on its impl, so that the app writes nothing:
/// `impl<S: Has<AuditState> + 'static> Middleware<S> for Audit`.
#[diagnostic::on_unimplemented(
    message = "the state `{Self}` has no field of type `{T}`",
    label = "`{Self}` does not implement `Has<{T}>`",
    note = "add a field of type `{T}` to `{Self}`, and put `#[derive(monet::State)]` on it",
    note = "each field type may appear only once: wrap a repeated type in its own newtype"
)]
pub trait Has<T> {
    fn get(&self) -> &T;
}
