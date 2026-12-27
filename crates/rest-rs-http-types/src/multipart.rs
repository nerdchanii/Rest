//! `multipart/form-data` bodies: file uploads and the form fields sent with
//! them. Start with [`crate::Request::multipart`].
//!
//! ```
//! use rest_rs_http::{Error, Request, Result};
//!
//! async fn upload(mut req: Request) -> Result<String> {
//!     let mut form = req.multipart(10 * 1024 * 1024)?; // at most 10 MiB in total
//!     let mut saved = Vec::new();
//!     while let Some(mut field) = form.next_field().await? {
//!         match field.name() {
//!             "title" => saved.push(field.text().await?),
//!             "file" => {
//!                 let name = field.file_name().unwrap_or("upload").to_owned();
//!                 let mut size = 0;
//!                 // Chunk by chunk: the file never sits in memory whole.
//!                 while let Some(chunk) = field.chunk().await? {
//!                     size += chunk.len(); // write `chunk` to disk or object storage here
//!                 }
//!                 saved.push(format!("{name}: {size} bytes"));
//!             }
//!             other => return Err(Error::bad_request(format!("unexpected field `{other}`"))),
//!         }
//!     }
//!     Ok(saved.join(", "))
//! }
//! ```

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use http::StatusCode;

use rest_rs_error::{Error, Result};

/// The fields of a multipart body, in the order the client sent them.
pub struct Multipart {
    inner: multer::Multipart<'static>,
}

/// One part: a form value or an uploaded file.
pub struct Field {
    inner: multer::Field<'static>,
    name: String,
}

/// Carries the "too large" signal through the parser.
#[derive(Debug)]
struct StreamFailed {
    status: StatusCode,
}

impl std::fmt::Display for StreamFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("reading the request body failed")
    }
}

impl std::error::Error for StreamFailed {}

impl Multipart {
    pub(crate) fn new(
        body: impl Stream<Item = Result<Bytes>> + Send + 'static,
        boundary: String,
    ) -> Self {
        let body = body.map(|chunk| chunk.map_err(|e| StreamFailed { status: e.status() }));
        Self {
            inner: multer::Multipart::new(body, boundary),
        }
    }

    /// The next field, or `None` after the last one. Finish reading a field
    /// before asking for the next: what is left of it is skipped.
    pub async fn next_field(&mut self) -> Result<Option<Field>> {
        let field = self.inner.next_field().await.map_err(convert)?;
        Ok(field.map(|inner| Field {
            name: inner.name().unwrap_or("").to_owned(),
            inner,
        }))
    }
}

impl Field {
    /// The form field name (`<input name="...">`). Empty if the client sent none.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The file name the client claims, for a file field.
    ///
    /// This is untrusted input: never use it as a path. Generate your own
    /// name for storage and keep this one only for display.
    pub fn file_name(&self) -> Option<&str> {
        self.inner.file_name()
    }

    /// The `content-type` the client claims for this field. Untrusted too.
    pub fn content_type(&self) -> Option<&str> {
        self.inner.content_type().map(|mime| mime.as_ref())
    }

    /// The next chunk of this field, or `None` at its end.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>> {
        self.inner.chunk().await.map_err(convert)
    }

    /// The whole field in memory. Fine for form values and small files.
    pub async fn bytes(self) -> Result<Bytes> {
        self.inner.bytes().await.map_err(convert)
    }

    /// The whole field as text. Invalid UTF-8 is a `400`.
    pub async fn text(self) -> Result<String> {
        let bytes = self.bytes().await?;
        String::from_utf8(bytes.into())
            .map_err(|_| Error::bad_request("multipart field is not valid UTF-8"))
    }
}

fn convert(error: multer::Error) -> Error {
    if let multer::Error::StreamReadFailed(source) = &error {
        // Too large, or too slow: say so, as for any other body.
        match source
            .downcast_ref::<StreamFailed>()
            .map(|failed| failed.status)
        {
            Some(StatusCode::PAYLOAD_TOO_LARGE) => {
                return Error::new(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
            }
            Some(StatusCode::REQUEST_TIMEOUT) => {
                return Error::new(StatusCode::REQUEST_TIMEOUT, "request body timed out");
            }
            _ => {}
        }
    }
    Error::bad_request("invalid multipart body").with_detail(error.to_string())
}
