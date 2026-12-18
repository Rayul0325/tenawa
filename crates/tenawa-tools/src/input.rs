//! The input of a tool: what it accepts ([`InputSpec`]) and the checked
//! values a tool reads ([`Input`]).
//!
//! The dispatcher checks every call against the tool's spec before the tool
//! runs (and after the level check, so that only a caller who may use the
//! tool is told what is wrong): the input is a JSON object, every key is one the tool
//! accepts, required keys are present, and each value has the declared type
//! and is inside its range. Anything else is `invalid_input` naming the key.
//! A key given as `null` counts as not given.

use serde_json::{Map, Value, json};
use tenawa_core::{ErrorCode, ToolError, ToolResult};

/// What one input key holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Text of `min..=max` characters.
    Text { min: usize, max: usize },
    /// One of these words.
    Word(&'static [&'static str]),
    /// A whole number in `min..=max`.
    Integer { min: i64, max: i64 },
    /// `true` or `false`.
    Flag,
    /// A list of `min..=max` texts, each of at most `max_chars` characters.
    Texts { min: usize, max: usize, max_chars: usize },
    /// Any JSON object, passed on unchanged.
    Object,
    /// Any JSON value; the tool checks it itself.
    Any,
}

/// One input key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Param {
    pub name: &'static str,
    pub kind: Kind,
    pub required: bool,
    /// One sentence for the tool list.
    pub about: &'static str,
}

/// The input keys a tool accepts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputSpec {
    params: Vec<Param>,
}

impl InputSpec {
    /// A tool without input.
    pub fn new() -> InputSpec {
        InputSpec::default()
    }

    /// Add a key the caller must give.
    #[must_use]
    pub fn required(mut self, name: &'static str, kind: Kind, about: &'static str) -> InputSpec {
        self.params.push(Param { name, kind, required: true, about });
        self
    }

    /// Add a key the caller may leave out.
    #[must_use]
    pub fn optional(mut self, name: &'static str, kind: Kind, about: &'static str) -> InputSpec {
        self.params.push(Param { name, kind, required: false, about });
        self
    }

    /// The declared keys, in the order they were added.
    pub fn params(&self) -> &[Param] {
        &self.params
    }

    /// The names of the declared keys.
    pub fn keys(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.params.iter().map(|param| param.name)
    }

    /// The JSON Schema of the input object (for tool lists).
    pub fn json_schema(&self) -> Value {
        let mut properties = Map::new();
        for param in &self.params {
            let mut property = param.kind.json_schema();
            property.insert("description".to_string(), json!(param.about));
            properties.insert(param.name.to_string(), Value::Object(property));
        }
        let required: Vec<&str> =
            self.params.iter().filter(|param| param.required).map(|param| param.name).collect();
        let mut schema = Map::new();
        schema.insert("type".to_string(), json!("object"));
        schema.insert("properties".to_string(), Value::Object(properties));
        if !required.is_empty() {
            schema.insert("required".to_string(), json!(required));
        }
        schema.insert("additionalProperties".to_string(), json!(false));
        Value::Object(schema)
    }

    /// Check `input` against this spec. `null` stands for an empty object.
    pub fn check(&self, input: Value) -> ToolResult<Input> {
        let given = match input {
            Value::Null => Map::new(),
            Value::Object(given) => given,
            _ => return Err(invalid("The input must be a JSON object.")),
        };
        if let Some(unknown) = given.keys().find(|key| !self.keys().any(|known| known == key.as_str())) {
            return Err(invalid(format!("Unknown input key `{unknown}`.")));
        }
        let mut values = Map::new();
        for param in &self.params {
            match given.get(param.name) {
                None | Some(Value::Null) if param.required => {
                    return Err(invalid(format!("`{}` is required.", param.name)));
                }
                None | Some(Value::Null) => {}
                Some(value) => {
                    param.kind.check(param.name, value)?;
                    values.insert(param.name.to_string(), value.clone());
                }
            }
        }
        Ok(Input { values })
    }
}

impl Kind {
    /// Text of 1 to `max` characters.
    pub const fn text(max: usize) -> Kind {
        Kind::Text { min: 1, max }
    }

    /// A whole number in `min..=max`.
    pub const fn integer(min: i64, max: i64) -> Kind {
        Kind::Integer { min, max }
    }

    fn check(&self, name: &str, value: &Value) -> ToolResult<()> {
        let fits = match self {
            Kind::Text { min, max } => {
                value.as_str().is_some_and(|text| (*min..=*max).contains(&text.chars().count()))
            }
            Kind::Word(words) => value.as_str().is_some_and(|text| words.contains(&text)),
            Kind::Integer { min, max } => {
                value.as_i64().is_some_and(|number| (*min..=*max).contains(&number))
            }
            Kind::Flag => value.is_boolean(),
            Kind::Texts { min, max, max_chars } => value.as_array().is_some_and(|items| {
                (*min..=*max).contains(&items.len())
                    && items
                        .iter()
                        .all(|item| item.as_str().is_some_and(|text| text.chars().count() <= *max_chars))
            }),
            Kind::Object => value.is_object(),
            Kind::Any => true,
        };
        if fits { Ok(()) } else { Err(invalid(format!("`{name}` must be {}.", self.wanted()))) }
    }

    /// What a value of this kind must be, to finish "`key` must be ...".
    fn wanted(&self) -> String {
        match self {
            Kind::Text { min, max } => format!("text of {min} to {max} characters"),
            Kind::Word(words) => format!("one of: {}", words.join(", ")),
            Kind::Integer { min, max } => format!("a whole number from {min} to {max}"),
            Kind::Flag => "true or false".to_string(),
            Kind::Texts { min, max, max_chars } => {
                format!("a list of {min} to {max} texts of at most {max_chars} characters each")
            }
            Kind::Object => "a JSON object".to_string(),
            Kind::Any => "given".to_string(),
        }
    }

    fn json_schema(&self) -> Map<String, Value> {
        let schema = match self {
            Kind::Text { min, max } => json!({"type": "string", "minLength": min, "maxLength": max}),
            Kind::Word(words) => json!({"type": "string", "enum": words}),
            Kind::Integer { min, max } => json!({"type": "integer", "minimum": min, "maximum": max}),
            Kind::Flag => json!({"type": "boolean"}),
            Kind::Texts { min, max, max_chars } => json!({
                "type": "array", "items": {"type": "string", "maxLength": max_chars},
                "minItems": min, "maxItems": max
            }),
            Kind::Object => json!({"type": "object"}),
            Kind::Any => json!({}),
        };
        match schema {
            Value::Object(fields) => fields,
            _ => Map::new(),
        }
    }
}

/// The checked input of one call. A getter returns `None` for a key that was
/// not given (or was given as `null`), and for a key of another kind.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Input {
    values: Map<String, Value>,
}

impl Input {
    /// The text (or word) given for `key`.
    pub fn text(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(Value::as_str)
    }

    /// The text given for a required `key`.
    pub fn required_text(&self, key: &str) -> ToolResult<&str> {
        self.text(key).ok_or_else(|| invalid(format!("`{key}` is required.")))
    }

    /// The whole number given for `key`.
    pub fn integer(&self, key: &str) -> Option<i64> {
        self.values.get(key).and_then(Value::as_i64)
    }

    /// The flag given for `key`.
    pub fn flag(&self, key: &str) -> Option<bool> {
        self.values.get(key).and_then(Value::as_bool)
    }

    /// The list of texts given for `key`.
    pub fn texts(&self, key: &str) -> Option<Vec<&str>> {
        self.values
            .get(key)
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).collect())
    }

    /// The raw value given for `key`.
    pub fn value(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    /// Whether `key` was given.
    pub fn has(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    /// The input as a JSON object (keys given as `null` are left out).
    pub fn to_json(&self) -> Value {
        Value::Object(self.values.clone())
    }
}

/// An `invalid_input` error with this sentence.
pub(crate) fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: &[&str] = &["agents", "all"];

    fn spec() -> InputSpec {
        InputSpec::new()
            .required("id", Kind::Text { min: 1, max: 5 }, "The session.")
            .optional("lines", Kind::Integer { min: 1, max: 400 }, "How many lines.")
            .optional("scope", Kind::Word(WORDS), "Which sessions.")
            .optional("force", Kind::Flag, "Send anyway.")
            .optional("keys", Kind::Texts { min: 1, max: 3, max_chars: 4 }, "The keys.")
            .optional("args", Kind::Object, "Passed on.")
            .optional("anything", Kind::Any, "Unchecked.")
    }

    fn refusal(input: Value) -> String {
        let error = spec().check(input).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        error.message
    }

    #[test]
    fn a_fitting_input_is_accepted_and_read_back_typed() {
        let input = spec()
            .check(json!({"id": "t1", "lines": 400, "scope": "all", "force": true,
                "keys": ["a", "b"], "args": {"x": [1]}, "anything": 3.5}))
            .unwrap();
        assert_eq!(input.text("id"), Some("t1"));
        assert_eq!(input.required_text("id").unwrap(), "t1");
        assert_eq!(input.integer("lines"), Some(400));
        assert_eq!(input.text("scope"), Some("all"));
        assert_eq!(input.flag("force"), Some(true));
        assert_eq!(input.texts("keys"), Some(vec!["a", "b"]));
        assert_eq!(input.value("args"), Some(&json!({"x": [1]})));
        assert_eq!(input.value("anything"), Some(&json!(3.5)));
        assert!(input.has("lines") && !input.has("nope"));
    }

    #[test]
    fn an_unknown_key_is_refused_by_name() {
        assert!(refusal(json!({"id": "t1", "colour": "red"})).contains("`colour`"));
    }

    #[test]
    fn the_input_must_be_an_object_and_null_stands_for_an_empty_one() {
        assert!(refusal(json!(["t1"])).contains("object"));
        assert!(refusal(json!("t1")).contains("object"));
        assert!(InputSpec::new().check(Value::Null).is_ok());
        assert!(InputSpec::new().check(json!({})).is_ok());
    }

    #[test]
    fn a_missing_required_key_is_refused_by_name() {
        assert!(refusal(json!({})).contains("`id`"));
        assert!(refusal(json!({"id": null})).contains("`id`"), "null counts as not given");
        assert!(refusal(Value::Null).contains("`id`"));
    }

    #[test]
    fn a_null_value_counts_as_not_given() {
        let input = spec().check(json!({"id": "t1", "lines": null, "force": null})).unwrap();
        assert_eq!(input.integer("lines"), None);
        assert!(!input.has("force"));
        assert_eq!(input.to_json(), json!({"id": "t1"}));
    }

    #[test]
    fn text_has_a_length_in_characters() {
        assert!(refusal(json!({"id": ""})).contains("`id`"));
        assert!(refusal(json!({"id": "123456"})).contains("`id`"));
        assert!(refusal(json!({"id": 7})).contains("`id`"));
        // Five Korean letters are five characters, whatever they weigh in bytes.
        assert!(spec().check(json!({"id": "가나다라마"})).is_ok());
    }

    #[test]
    fn a_number_must_be_whole_and_inside_its_range() {
        for bad in [json!(0), json!(401), json!(-1), json!(80.5), json!("80"), json!(true)] {
            assert!(refusal(json!({"id": "t1", "lines": bad})).contains("`lines`"), "{bad}");
        }
        for good in [1, 80, 400] {
            assert_eq!(
                spec().check(json!({"id": "t1", "lines": good})).unwrap().integer("lines"),
                Some(good)
            );
        }
    }

    #[test]
    fn a_word_must_be_one_of_the_list() {
        let message = refusal(json!({"id": "t1", "scope": "some"}));
        assert!(
            message.contains("`scope`") && message.contains("agents") && message.contains("all"),
            "{message}"
        );
        assert!(refusal(json!({"id": "t1", "scope": 1})).contains("`scope`"));
    }

    #[test]
    fn a_flag_must_be_true_or_false() {
        assert!(refusal(json!({"id": "t1", "force": "yes"})).contains("`force`"));
        assert!(refusal(json!({"id": "t1", "force": 1})).contains("`force`"));
        assert_eq!(spec().check(json!({"id": "t1", "force": false})).unwrap().flag("force"), Some(false));
    }

    #[test]
    fn a_list_of_texts_has_a_length_and_holds_texts_only() {
        for bad in [json!([]), json!(["a", "b", "c", "d"]), json!(["a", 1]), json!("a"), json!(["12345"])] {
            assert!(refusal(json!({"id": "t1", "keys": bad})).contains("`keys`"), "{bad}");
        }
        assert!(spec().check(json!({"id": "t1", "keys": ["a", "b", "c"]})).is_ok());
    }

    #[test]
    fn an_object_must_be_an_object() {
        assert!(refusal(json!({"id": "t1", "args": [1]})).contains("`args`"));
        assert!(refusal(json!({"id": "t1", "args": "x"})).contains("`args`"));
    }

    #[test]
    fn the_schema_names_every_key_its_type_and_its_range() {
        let schema = spec().json_schema();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["id"]));
        let properties = schema["properties"].as_object().unwrap();
        let keys: Vec<&str> = properties.keys().map(String::as_str).collect();
        assert_eq!(keys.len(), 7);
        assert_eq!(
            spec().keys().collect::<Vec<_>>(),
            ["id", "lines", "scope", "force", "keys", "args", "anything"]
        );
        assert_eq!(
            properties["id"],
            json!({"type": "string", "minLength": 1, "maxLength": 5, "description": "The session."})
        );
        assert_eq!(
            properties["lines"],
            json!({"type": "integer", "minimum": 1, "maximum": 400, "description": "How many lines."})
        );
        assert_eq!(
            properties["scope"],
            json!({"type": "string", "enum": ["agents", "all"], "description": "Which sessions."})
        );
        assert_eq!(properties["force"], json!({"type": "boolean", "description": "Send anyway."}));
        assert_eq!(
            properties["keys"],
            json!({"type": "array", "items": {"type": "string", "maxLength": 4}, "minItems": 1,
                "maxItems": 3, "description": "The keys."})
        );
        assert_eq!(properties["args"], json!({"type": "object", "description": "Passed on."}));
        assert_eq!(properties["anything"], json!({"description": "Unchecked."}));
        assert_eq!(
            InputSpec::new().json_schema(),
            json!({"type": "object", "properties": {}, "additionalProperties": false})
        );
    }
}
