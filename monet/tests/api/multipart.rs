use http::{StatusCode, header};
use monet::{BodyLimit, IntoResponse, Request, body::Body, error::MultipartError};

const FORM: &str = "--X\r\n\
    Content-Disposition: form-data; name=\"title\"\r\n\r\n\
    Holiday\r\n\
    --X\r\n\
    Content-Disposition: form-data; name=\"photo\"; filename=\"beach.png\"\r\n\
    Content-Type: image/png\r\n\r\n\
    PNGDATA\r\n\
    --X--\r\n";

fn request(content_type: &str, body: &'static str) -> Request {
    let req = http::Request::post("/").header(header::CONTENT_TYPE, content_type);
    req.body(Body::from(body)).unwrap().into()
}

#[test]
fn the_fields_are_read_in_order() {
    let req = request("multipart/form-data; boundary=X", FORM);
    monet::block_on(async {
        let mut form = req.into_multipart().unwrap();
        let field = form.next_field().await.unwrap().unwrap();
        assert_eq!(field.name(), Some("title"));
        assert_eq!(field.file_name(), None);
        assert_eq!(field.text().await.unwrap(), "Holiday");

        let mut field = form.next_field().await.unwrap().unwrap();
        assert_eq!(field.name(), Some("photo"));
        assert_eq!(field.file_name(), Some("beach.png"));
        assert_eq!(field.content_type(), Some("image/png"));
        assert_eq!(field.chunk().await.unwrap().unwrap(), "PNGDATA");
        assert!(field.chunk().await.unwrap().is_none());
        drop(field);

        assert!(form.next_field().await.unwrap().is_none());
    });
}

#[test]
fn a_body_that_isnt_a_multipart_form_is_rejected() {
    let err = request("application/json", "{}")
        .into_multipart()
        .unwrap_err();
    assert!(matches!(err, MultipartError::MissingContentType));
    assert_eq!(
        err.into_response().status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );

    let err = request("multipart/form-data", FORM)
        .into_multipart()
        .unwrap_err();
    assert!(matches!(err, MultipartError::MissingContentType));

    let req = request("multipart/form-data; boundary=X", "--X\r\nbroken");
    let err = monet::block_on(async {
        let mut form = req.into_multipart().unwrap();
        form.next_field().await.unwrap_err()
    });
    assert_eq!(err.status(), StatusCode::BAD_REQUEST);
}

#[test]
fn a_form_over_the_body_limit_is_rejected() {
    let mut req = request("multipart/form-data; boundary=X", FORM);
    req.insert_ext(BodyLimit(16));
    let err = req.into_multipart().unwrap_err();
    assert!(matches!(err, MultipartError::TooLarge { limit: 16 }));
    assert_eq!(err.into_response().status(), StatusCode::PAYLOAD_TOO_LARGE);
}
