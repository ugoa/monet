use http::{StatusCode, header};
use monet::{
    BodyLimit, IntoResponse, Request,
    body::Body,
    error::MultipartError,
    multipart::{MultipartForm, UploadedFile},
};
use serde::{Deserialize, de::DeserializeOwned};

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

fn text(name: &str, value: &str) -> String {
    format!("--X\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
}

fn file(name: &str, file_name: &str, content_type: &str, data: &str) -> String {
    format!(
        "--X\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\n\
         Content-Type: {content_type}\r\n\r\n{data}\r\n"
    )
}

fn read_form<T: DeserializeOwned>(parts: &[String]) -> Result<T, MultipartError> {
    let body = parts.concat() + "--X--\r\n";
    let req = http::Request::post("/")
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=X")
        .body(Body::from(body))
        .unwrap();
    monet::block_on(Request::from(req).into_multipart_form::<T>()).map(|MultipartForm(form)| form)
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Role {
    Admin,
    Member,
}

#[derive(Debug, Deserialize)]
struct Profile {
    name: String,
    age: u8,
    role: Role,
    tags: Vec<String>,
    nickname: Option<String>,
    bio: Option<String>,
    avatar: UploadedFile,
    photos: Vec<UploadedFile>,
    cover: Option<UploadedFile>,
}

#[test]
fn one_struct_takes_the_text_fields_and_the_files() {
    let profile: Profile = read_form(&[
        text("name", "Ann"),
        text("age", "42"),
        text("role", "admin"),
        text("tags", "rust"),
        text("tags", "web"),
        text("bio", ""),
        file("avatar", "me.png", "image/png", "PNG"),
        file("photos", "a.jpg", "image/jpeg", "A"),
        file("photos", "b.jpg", "image/jpeg", "BB"),
        // A file input that the user left empty.
        file("cover", "", "application/octet-stream", ""),
    ])
    .unwrap();

    assert_eq!(profile.name, "Ann");
    assert_eq!(profile.age, 42);
    assert_eq!(profile.role, Role::Admin);
    assert_eq!(profile.tags, ["rust", "web"]);
    assert_eq!(profile.nickname, None);
    assert_eq!(profile.bio, None);
    assert_eq!(profile.avatar.file_name, "me.png");
    assert_eq!(profile.avatar.content_type.as_deref(), Some("image/png"));
    assert_eq!(profile.avatar.bytes, "PNG");
    let photos: Vec<_> = profile
        .photos
        .iter()
        .map(|p| (&*p.file_name, p.bytes.len()))
        .collect();
    assert_eq!(photos, [("a.jpg", 1), ("b.jpg", 2)]);
    assert!(profile.cover.is_none());
}

#[test]
fn a_form_that_doesnt_fit_the_struct_is_rejected_naming_the_field() {
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Signup {
        name: String,
        age: u8,
        avatar: UploadedFile,
    }
    let avatar = || file("avatar", "me.png", "image/png", "PNG");
    let cases = [
        (vec![text("name", "Ann"), avatar()], "missing field `age`"),
        (
            vec![text("name", "Ann"), text("age", "old"), avatar()],
            "age: can't parse \"old\"",
        ),
        (
            vec![
                text("name", "Ann"),
                text("age", "1"),
                text("avatar", "me.png"),
            ],
            "avatar: invalid type: string \"me.png\", expected struct UploadedFile",
        ),
        (
            vec![
                file("name", "n.txt", "text/plain", "Ann"),
                text("age", "1"),
                avatar(),
            ],
            "name: invalid type: a file, expected a string",
        ),
        (
            vec![
                text("name", "Ann"),
                text("name", "Bob"),
                text("age", "1"),
                avatar(),
            ],
            "name: expected one value, but the form has 2",
        ),
    ];
    for (parts, expected) in cases {
        let err = read_form::<Signup>(&parts).unwrap_err();
        assert!(matches!(err, MultipartError::Data(_)), "{err}");
        assert!(err.to_string().contains(expected), "{err}");
        assert_eq!(
            err.into_response().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
}
