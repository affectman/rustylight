use anyhow::{Context, Result, bail, ensure};
use std::collections::HashMap;
use xml::reader::{ParserConfig2, XmlEvent};

use crate::{App, HostError};

#[derive(Default)]
pub(crate) struct Reply {
    fields: HashMap<String, String>,
    pub(crate) apps: Vec<App>,
}

impl Reply {
    pub(crate) fn optional(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(String::as_str)
    }

    pub(crate) fn field(&self, key: &str) -> Result<&str> {
        self.optional(key)
            .with_context(|| format!("Response omitted {key}"))
    }

    pub(crate) fn parse(body: &[u8]) -> Result<Self> {
        let mut path = Vec::new();
        let mut reply = Self::default();
        let mut app = HashMap::new();
        let mut value = String::new();
        let parser = ParserConfig2::new()
            .allow_multiple_root_elements(false)
            .max_name_length(128)
            .max_attributes(32)
            .max_attribute_length(1024)
            .max_data_length(crate::http::BODY_LIMIT)
            .max_entity_expansion_length(1024);
        for event in parser.create_reader(body) {
            match event? {
                XmlEvent::StartElement {
                    name, attributes, ..
                } => {
                    if path.is_empty() {
                        ensure!(name.local_name == "root", "Invalid GameStream response");
                        let attr = |key| {
                            attributes
                                .iter()
                                .find(|a| a.name.local_name == key)
                                .map(|a| a.value.as_str())
                        };
                        match attr("status_code").context("Missing protocol status")? {
                            "200" => {}
                            "401" => return Err(HostError::Revoked.into()),
                            "599" => return Err(HostError::Busy.into()),
                            "400"
                                if matches!(
                                    attr("status_message"),
                                    Some(
                                        "host already has an active session"
                                            | "An app is already running on this host"
                                    )
                                ) =>
                            {
                                return Err(HostError::Busy.into());
                            }
                            "400"
                                if matches!(
                                    attr("status_message"),
                                    Some(
                                        "no session to resume" | "reservation expired or replaced"
                                    )
                                ) =>
                            {
                                return Err(HostError::Expired.into());
                            }
                            "503" if attr("status_message") == Some("No running app to resume") => {
                                return Err(HostError::Expired.into());
                            }
                            "503"
                                if attr("status_message").is_some_and(|message| {
                                    message
                                        .starts_with("Failed to initialize video capture/encoding.")
                                }) =>
                            {
                                return Err(HostError::CaptureUnavailable.into());
                            }
                            "400" if attr("status_message") == Some("pairing busy") => {
                                bail!("Pairing is busy. Try again later.")
                            }
                            code => {
                                // The host's own words help more than the number alone; only
                                // printable text of a sane length is shown.
                                let message =
                                    attr("status_message").map(str::trim).filter(|message| {
                                        !message.is_empty()
                                            && message.len() <= 200
                                            && !message.chars().any(char::is_control)
                                    });
                                match message {
                                    Some(message) => bail!(
                                        "Host rejected the request (GameStream status {code}): {message}"
                                    ),
                                    None => {
                                        bail!(
                                            "Host rejected the request (GameStream status {code})"
                                        )
                                    }
                                }
                            }
                        }
                    }
                    ensure!(path.len() < 8, "XML nesting limit exceeded");
                    path.push(name.local_name);
                    value.clear();
                }
                XmlEvent::Characters(s) | XmlEvent::CData(s) | XmlEvent::Whitespace(s) => {
                    value.push_str(&s);
                }
                XmlEvent::EndElement { .. } => {
                    if path.len() == 3 && path[1] == "App" {
                        app.insert(path[2].clone(), std::mem::take(&mut value));
                    } else if path.len() == 2 {
                        if path[1] == "App" {
                            reply.apps.push(App {
                                id: app.remove("ID").context("App omitted ID")?.parse()?,
                                title: app.remove("AppTitle").context("App omitted title")?,
                            });
                            app.clear();
                        } else {
                            let previous = reply
                                .fields
                                .insert(path[1].clone(), std::mem::take(&mut value));
                            ensure!(previous.is_none(), "Duplicate field in GameStream response");
                        }
                    }
                    path.pop();
                    value.clear();
                }
                _ => {}
            }
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Damaged GameStream replies never panic the XML reader.
    #[test]
    fn replies_survive_damage() {
        let valid = br#"<?xml version="1.0"?><root status_code="200" status_message="OK"><hostname>PC</hostname><uniqueid>id</uniqueid><App><AppTitle>Desktop</AppTitle><ID>5</ID></App><App><AppTitle>Game</AppTitle><ID>7</ID></App><currentgame>0</currentgame></root>"#;
        let mut state = 0x5eed_0005_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        assert!(Reply::parse(valid).is_ok());
        for _ in 0..20_000 {
            let mut damaged = valid.to_vec();
            for _ in 0..=next() % 4 {
                let at = (next() as usize) % damaged.len().max(1);
                match next() % 3 {
                    0 if !damaged.is_empty() => damaged[at] = next() as u8,
                    1 => damaged.truncate(at),
                    _ => damaged.insert(at.min(damaged.len()), next() as u8),
                }
            }
            let _ = Reply::parse(&damaged);
        }
    }
}
