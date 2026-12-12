Reads forms sent as `multipart/form-data`, the encoding that browsers use for forms with file
uploads. It needs the `multipart` feature.

```html
<form method="post" action="/profile" enctype="multipart/form-data">
  <input name="name">
  <input name="avatar" type="file">
  <input name="photos" type="file" multiple>
</form>
```

# The whole form at once

[`Request::into_multipart_form`](crate::Request::into_multipart_form) reads the form into a struct,
files included. Each field of the struct takes the form field of the same name, and an
[`UploadedFile`] holds a file's name, type and bytes:

```rust
use monet::{
    Request,
    multipart::{MultipartForm, UploadedFile},
    response::Result,
};

#[derive(serde::Deserialize)]
struct Profile {
    name: String,
    avatar: UploadedFile,
    photos: Vec<UploadedFile>,
}

async fn save(req: Request) -> Result<String> {
    let MultipartForm(profile) = req.into_multipart_form::<Profile>().await?;
    let size = profile.avatar.bytes.len();
    Ok(format!("{}: {size} bytes, {} photos", profile.name, profile.photos.len()))
}
```

# One field at a time

[`Request::into_multipart`](crate::Request::into_multipart) hands out the fields in the order the
browser sent them, so a large file can be read chunk by chunk, or written to disk without holding
all of it in memory:

```rust
use monet::{Request, response::Result};

async fn upload(req: Request) -> Result<String> {
    let mut form = req.into_multipart()?;
    let mut total = 0;
    while let Some(mut field) = form.next_field().await? {
        while let Some(chunk) = field.chunk().await? {
            total += chunk.len();
        }
    }
    Ok(format!("received {total} bytes"))
}
```

# Size limit

A form may be at most 2 MiB by default, and a larger one fails with a `413 Payload Too Large`. The
[`BodyLimit`](crate::middleware::BodyLimit) middleware sets another limit for the routes it wraps:

```rust
use monet::{Request, Router, middleware::BodyLimit, router::post};
# async fn upload(_req: Request) {}

let app = Router::new()
    .at("/upload", post(upload))
    .wrap(BodyLimit(50 * 1024 * 1024));
```

Every error of this module is a [`MultipartError`], which turns into a response with a fitting
status, so `?` works in a handler that returns [`response::Result`](crate::response::Result).
