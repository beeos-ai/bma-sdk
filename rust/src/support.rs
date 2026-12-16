//! Building blocks of the generated types.

/// A zero-sized type that reads and writes exactly one string, such as the
/// `type` discriminator of an event. Deserializing any other value fails, so
/// an untagged enum picks the variant whose tag matches.
macro_rules! tag {
    ($name:ident, $value:literal) => {
        #[doc = concat!("The string `\"", $value, "\"`.")]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
        pub struct $name;

        impl $name {
            /// The string this tag stands for.
            pub const VALUE: &'static str = $value;
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str($value)
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                let value = <::std::borrow::Cow<'de, str> as ::serde::Deserialize>::deserialize(
                    deserializer,
                )?;
                if value == $value {
                    Ok($name)
                } else {
                    Err(<D::Error as ::serde::de::Error>::invalid_value(
                        ::serde::de::Unexpected::Str(&value),
                        &$value,
                    ))
                }
            }
        }
    };
}

/// An open string enum: the values the contract names, and `Other` for a
/// value added later.
macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $value:literal,)* }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum $name {
            $(
                #[doc = concat!("`\"", $value, "\"`")]
                $variant,
            )*
            /// A value this version of the SDK does not know.
            Other(String),
        }

        impl $name {
            /// The wire value.
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $value,)*
                    Self::Other(value) => value,
                }
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                match value {
                    $($value => Self::$variant,)*
                    other => Self::Other(other.to_string()),
                }
            }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = <::std::borrow::Cow<'de, str> as ::serde::Deserialize>::deserialize(deserializer)?;
                Ok(Self::from(value.as_ref()))
            }
        }

        impl $crate::support::QueryValue for $name {
            fn push(&self, query: &mut Vec<(String, String)>, name: &str) {
                query.push((name.to_string(), self.as_str().to_string()));
            }
        }
    };
}

/// `Option<Option<T>>` for a request field that may be left out (`None`) or
/// sent as null (`Some(None)`).
pub(crate) mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(crate) fn serialize<T: Serialize, S: Serializer>(
        value: &Option<Option<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

/// A query parameter value: scalars once, lists once per item.
pub trait QueryValue {
    /// Appends `name=value` pairs.
    fn push(&self, query: &mut Vec<(String, String)>, name: &str);
}

macro_rules! scalar_query {
    ($($ty:ty),*) => {
        $(impl QueryValue for $ty {
            fn push(&self, query: &mut Vec<(String, String)>, name: &str) {
                query.push((name.to_string(), self.to_string()));
            }
        })*
    };
}

scalar_query!(String, i64, f64, bool);

impl<T: QueryValue> QueryValue for Option<T> {
    fn push(&self, query: &mut Vec<(String, String)>, name: &str) {
        if let Some(value) = self {
            value.push(query, name);
        }
    }
}

impl<T: QueryValue> QueryValue for Vec<T> {
    fn push(&self, query: &mut Vec<(String, String)>, name: &str) {
        for value in self {
            value.push(query, name);
        }
    }
}

pub(crate) fn push_query<T: QueryValue>(query: &mut Vec<(String, String)>, name: &str, value: &T) {
    value.push(query, name);
}
