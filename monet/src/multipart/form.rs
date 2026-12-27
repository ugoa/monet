//! A whole multipart form read into one struct, text fields and files alike.

use bytes::Bytes;
use serde::{
    Deserialize, Deserializer,
    de::{
        DeserializeOwned, Error as _, Expected, IntoDeserializer, Unexpected, Visitor,
        value::{Error, MapDeserializer, SeqDeserializer},
    },
    forward_to_deserialize_any,
};

use super::Multipart;
use crate::{Request, error::MultipartError};

/// A `multipart/form-data` body read into `T`, which [`Request::into_multipart_form`] returns.
#[derive(Debug, Clone, Copy, Default)]
pub struct MultipartForm<T>(pub T);

impl<T> std::ops::Deref for MultipartForm<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl<T> std::ops::DerefMut for MultipartForm<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// A file from a multipart form, as a field of the struct that [`Request::into_multipart_form`]
/// fills.
#[derive(Debug, Clone, Deserialize)]
pub struct UploadedFile {
    /// The file's name on the client's computer, such as `me.png`. The client can send any name,
    /// even `../../etc/passwd`, so don't build a path from it.
    pub file_name: String,

    pub content_type: Option<String>,
    #[serde(deserialize_with = "bytes_from_buf")]
    pub bytes: Bytes,
}

impl Request {
    /// Reads a `multipart/form-data` body into `T`, through serde. A text field fills the struct
    /// field of the same name, just like [`Request::into_form`]: numbers get parsed, a repeated
    /// field fills a `Vec`, and an empty one is `None` in an `Option`. A file fills an
    /// [`UploadedFile`], an `Option<UploadedFile>` or a `Vec<UploadedFile>`. A file input the user
    /// left empty counts as missing.
    ///
    /// The whole form, files included, is read into memory, up to the body limit. To read a large
    /// file chunk by chunk, use [`Request::into_multipart`] instead.
    pub async fn into_multipart_form<T>(self) -> Result<MultipartForm<T>, MultipartError>
    where
        T: DeserializeOwned,
    {
        let fields = read_fields(self.into_multipart()?).await?;
        serde_path_to_error::deserialize(FormDeserializer(fields))
            .map(MultipartForm)
            .map_err(MultipartError::Data)
    }
}

enum Part {
    Text(String),
    File(UploadedFile),
}

/// Reads every field, and groups the parts of each name in the order the names first appear.
async fn read_fields(mut form: Multipart) -> Result<Vec<(String, Vec<Part>)>, MultipartError> {
    let mut fields: Vec<(String, Vec<Part>)> = Vec::new();
    while let Some(field) = form.next_field().await? {
        let name = field.name().unwrap_or_default().to_owned();
        let part = match field.file_name() {
            Some(file_name) => {
                let file_name = file_name.to_owned();
                let content_type = field.content_type().map(str::to_owned);
                let bytes = field.bytes().await?;
                // A browser sends a file input that the user left empty as an empty, unnamed file.
                if file_name.is_empty() && bytes.is_empty() {
                    continue;
                }
                Part::File(UploadedFile {
                    file_name,
                    content_type,
                    bytes,
                })
            }
            None => Part::Text(field.text().await?),
        };
        match fields.iter_mut().find(|(seen, _)| *seen == name) {
            Some((_, parts)) => parts.push(part),
            None => fields.push((name, vec![part])),
        }
    }
    Ok(fields)
}

fn bytes_from_buf<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Bytes, D::Error> {
    struct BytesVisitor;
    impl Visitor<'_> for BytesVisitor {
        type Value = Bytes;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("the bytes of a file")
        }
        fn visit_byte_buf<E>(self, bytes: Vec<u8>) -> Result<Bytes, E> {
            Ok(Bytes::from(bytes))
        }
        fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Bytes, E> {
            Ok(Bytes::copy_from_slice(bytes))
        }
    }
    deserializer.deserialize_byte_buf(BytesVisitor)
}

/// The whole form, as a map from each name to its parts.
struct FormDeserializer(Vec<(String, Vec<Part>)>);

impl<'de> Deserializer<'de> for FormDeserializer {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let fields = self.0.into_iter().map(|(name, parts)| (name, Parts(parts)));
        visitor.visit_map(MapDeserializer::new(fields))
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct enum identifier
        ignored_any
    }
}

/// The parts of one name: a sequence for a `Vec`, or else exactly one value.
struct Parts(Vec<Part>);

impl Parts {
    fn single(mut self) -> Result<OnePart, Error> {
        match self.0.len() {
            1 => Ok(OnePart(self.0.remove(0))),
            n => Err(Error::custom(format!(
                "expected one value, but the form has {n}"
            ))),
        }
    }
}

impl IntoDeserializer<'_, Error> for Parts {
    type Deserializer = Self;
    fn into_deserializer(self) -> Self {
        self
    }
}

macro_rules! single {
    ($($method:ident($($arg:ident: $ty:ty),*)),* $(,)?) => {$(
        fn $method<V: Visitor<'de>>(self, $($arg: $ty,)* visitor: V) -> Result<V::Value, Error> {
            self.single()?.$method($($arg,)* visitor)
        }
    )*};
}

impl<'de> Deserializer<'de> for Parts {
    type Error = Error;

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_seq(SeqDeserializer::new(self.0.into_iter().map(OnePart)))
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if self
            .0
            .iter()
            .all(|part| matches!(part, Part::Text(text) if text.is_empty()))
        {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    single! {
        deserialize_any(), deserialize_bool(), deserialize_i8(), deserialize_i16(),
        deserialize_i32(), deserialize_i64(), deserialize_i128(), deserialize_u8(),
        deserialize_u16(), deserialize_u32(), deserialize_u64(), deserialize_u128(),
        deserialize_f32(), deserialize_f64(), deserialize_char(), deserialize_str(),
        deserialize_string(), deserialize_bytes(), deserialize_byte_buf(), deserialize_unit(),
        deserialize_unit_struct(name: &'static str),
        deserialize_newtype_struct(name: &'static str),
        deserialize_tuple_struct(name: &'static str, len: usize), deserialize_map(),
        deserialize_struct(name: &'static str, fields: &'static [&'static str]),
        deserialize_enum(name: &'static str, variants: &'static [&'static str]),
        deserialize_identifier(), deserialize_ignored_any(),
    }
}

/// One part: a text, which is parsed into what the field asks for, or a file, which only an
/// `UploadedFile` takes.
struct OnePart(Part);

impl OnePart {
    fn text(self, expected: &dyn Expected) -> Result<String, Error> {
        match self.0 {
            Part::Text(text) => Ok(text),
            Part::File(_) => Err(Error::invalid_type(Unexpected::Other("a file"), expected)),
        }
    }
}

impl IntoDeserializer<'_, Error> for OnePart {
    type Deserializer = Self;
    fn into_deserializer(self) -> Self {
        self
    }
}

macro_rules! parse {
    ($($method:ident => $visit:ident),* $(,)?) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            let text = self.text(&visitor)?;
            match text.parse() {
                Ok(value) => visitor.$visit(value),
                Err(err) => Err(Error::custom(format_args!("can't parse {text:?}: {err}"))),
            }
        }
    )*};
}

impl<'de> Deserializer<'de> for OnePart {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.0 {
            Part::Text(text) => visitor.visit_string(text),
            Part::File(file) => {
                let content_type = match file.content_type {
                    Some(content_type) => FileValue::Text(content_type),
                    None => FileValue::None,
                };
                let fields = [
                    ("file_name", FileValue::Text(file.file_name)),
                    ("content_type", content_type),
                    ("bytes", FileValue::Bytes(Vec::from(file.bytes))),
                ];
                visitor.visit_map(MapDeserializer::new(fields.into_iter()))
            }
        }
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let text = self.text(&visitor)?;
        visitor.visit_string(text)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let text = self.text(&visitor)?;
        visitor.visit_string(text)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let text = self.text(&visitor)?;
        visitor.visit_byte_buf(text.into_bytes())
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let text = self.text(&visitor)?;
        visitor.visit_byte_buf(text.into_bytes())
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match &self.0 {
            Part::Text(text) if text.is_empty() => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        let text = self.text(&visitor)?;
        visitor.visit_enum(IntoDeserializer::<Error>::into_deserializer(text))
    }

    parse! {
        deserialize_bool => visit_bool, deserialize_char => visit_char,
        deserialize_i8 => visit_i8, deserialize_i16 => visit_i16, deserialize_i32 => visit_i32,
        deserialize_i64 => visit_i64, deserialize_i128 => visit_i128,
        deserialize_u8 => visit_u8, deserialize_u16 => visit_u16, deserialize_u32 => visit_u32,
        deserialize_u64 => visit_u64, deserialize_u128 => visit_u128,
        deserialize_f32 => visit_f32, deserialize_f64 => visit_f64,
    }

    forward_to_deserialize_any! {
        unit_struct seq tuple tuple_struct map struct identifier ignored_any
    }
}

/// A value inside a file, for the map that an `UploadedFile` is read from.
enum FileValue {
    Text(String),
    None,
    Bytes(Vec<u8>),
}

impl IntoDeserializer<'_, Error> for FileValue {
    type Deserializer = Self;
    fn into_deserializer(self) -> Self {
        self
    }
}

impl<'de> Deserializer<'de> for FileValue {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self {
            Self::Text(text) => visitor.visit_string(text),
            Self::None => visitor.visit_none(),
            Self::Bytes(bytes) => visitor.visit_byte_buf(bytes),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self {
            Self::None => visitor.visit_none(),
            value => visitor.visit_some(value),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        unit unit_struct newtype_struct seq tuple tuple_struct map struct enum identifier
        ignored_any
    }
}
