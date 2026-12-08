use std::path::Path;

use http::HeaderValue;
use mime::Mime;

use super::ServeDir;
use crate::{Handler, NEVER_FAIL, Request, ResponseFut, state::States};

#[derive(Clone, Debug)]
pub struct ServeFile(ServeDir);

impl ServeFile {
    pub fn new<P: AsRef<Path>>(path: P) -> Self {
        let mime = mime_guess::from_path(path.as_ref())
            .first_raw()
            .map(HeaderValue::from_static)
            .unwrap_or_else(|| {
                HeaderValue::from_str(mime::APPLICATION_OCTET_STREAM.as_ref()).expect(NEVER_FAIL)
            });

        Self(ServeDir::new_single_file(path, mime))
    }

    pub fn new_with_mime<P: AsRef<Path>>(path: P, mime: &Mime) -> Self {
        let mime = HeaderValue::from_str(mime.as_ref()).expect("mime isn't a valid header value");
        Self(ServeDir::new_single_file(path, mime))
    }

    pub fn precompressed_gzip(self) -> Self {
        Self(self.0.precompressed_gzip())
    }

    pub fn precompressed_br(self) -> Self {
        Self(self.0.precompressed_br())
    }

    pub fn precompressed_deflate(self) -> Self {
        Self(self.0.precompressed_deflate())
    }

    pub fn precompressed_zstd(self) -> Self {
        Self(self.0.precompressed_zstd())
    }

    pub fn ignore_multi_range_requests(self, ignore: bool) -> Self {
        Self(self.0.ignore_multi_range_requests(ignore))
    }
}

impl Handler for ServeFile {
    fn call<'a>(&'a self, states: &'a States, req: Request) -> ResponseFut<'a> {
        self.0.call(states, req)
    }
}
