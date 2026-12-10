use std::{error::Error as StdError, io};

use anyhow::Context;
use http::StatusCode;
use monet::error::{BytesError, JsonError, PathError, Rejection, find_rejection};

fn status_of(err: &(dyn StdError + 'static)) -> Option<StatusCode> {
    find_rejection(err).map(|resp| resp.status())
}

#[test]
fn a_rejection_in_an_anyhow_error_keeps_its_own_response() {
    let err = anyhow::Error::from(JsonError::MissingContentType);
    assert_eq!(
        status_of(err.as_ref()),
        Some(StatusCode::UNSUPPORTED_MEDIA_TYPE)
    );

    let err: Box<dyn StdError + Send + Sync> = PathError::MissingParams.into();
    assert_eq!(status_of(&*err), Some(StatusCode::INTERNAL_SERVER_ERROR));
}

#[test]
fn a_rejection_is_found_behind_context() {
    let err = Err::<(), _>(BytesError::TooLarge { limit: 10 })
        .context("reading the upload")
        .context("handling the request")
        .unwrap_err();
    let resp = find_rejection(err.as_ref()).unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        monet::block_on(http_body_util::BodyExt::collect(resp.into_body()))
            .unwrap()
            .to_bytes(),
        "The request body is larger than the limit of 10 bytes"
    );
}

#[test]
fn an_error_without_a_rejection_has_no_response() {
    let err = anyhow::Error::from(io::Error::other("disk full")).context("saving");
    assert_eq!(status_of(err.as_ref()), None);
}

#[test]
fn the_status_of_a_rejection_is_the_status_of_its_response() {
    fn generic<E: Rejection>(err: E) -> (StatusCode, StatusCode) {
        (err.status(), err.into_response().status())
    }
    assert_eq!(
        generic(JsonError::MissingContentType),
        (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        )
    );
}
