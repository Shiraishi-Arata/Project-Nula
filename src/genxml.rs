//! Packer for the Panfrost GenXML descriptor definitions.
//!
//! The descriptor layouts (FBD, shader environment, ...) are specified in
//! `v10.xml`/`common.xml`. Fields are placed by `<start>` in 32-bit words
//! (`word:bit`) or bits, with modifiers such as `minus(1)` or `shr(6)`
//! applied to the value before packing.

use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct FieldDef {
    pub name: String,
    pub start: u32,
    pub size: u32,
    pub ty: String,
    pub default: Option<String>,
    pub modifier: Option<(String, u32)>,
}

#[derive(Clone, Debug)]
pub struct StructDef {
    pub name: String,
    /// Size in 32-bit words, when given.
    pub size: Option<u32>,
    /// Alignment in bytes, when given.
    pub align: Option<u32>,
    pub fields: Vec<FieldDef>,
}

#[derive(Clone, Debug, Default)]
pub struct GenXml {
    pub structs: HashMap<String, StructDef>,
    pub enums: HashMap<String, Vec<(String, u64)>>,
}

fn attr(e: &quick_xml::events::BytesStart, key: &[u8]) -> Option<String> {
    for a in e.attributes().flatten() {
        if a.key.as_ref() == key {
            return Some(String::from_utf8_lossy(&a.value).to_string());
        }
    }
    None
}

fn parse_start(s: &str) -> u32 {
    match s.split_once(':') {
        Some((word, bit)) => word.parse::<u32>().unwrap_or(0) * 32 + bit.parse::<u32>().unwrap_or(0),
        None => s.parse::<u32>().unwrap_or(0),
    }
}

impl GenXml {
    pub fn load() -> GenXml {
        let mut g = GenXml::default();
        g.parse(include_str!("../isa/genxml/common.xml"));
        g.parse(include_str!("../isa/genxml/v10.xml"));
        g
    }

    pub fn parse(&mut self, xml: &str) {
        let mut reader = Reader::from_str(xml);
        let mut cur_struct: Option<StructDef> = None;
        let mut cur_enum: Option<(String, Vec<(String, u64)>)> = None;

        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                    b"struct" => {
                        cur_struct = Some(StructDef {
                            name: attr(&e, b"name").unwrap_or_default(),
                            size: attr(&e, b"size").and_then(|v| v.parse().ok()),
                            align: attr(&e, b"align").and_then(|v| v.parse().ok()),
                            fields: Vec::new(),
                        });
                    }
                    b"field" => {
                        if let Some(s) = cur_struct.as_mut() {
                            s.fields.push(FieldDef {
                                name: attr(&e, b"name").unwrap_or_default(),
                                start: parse_start(&attr(&e, b"start").unwrap_or_default()),
                                size: attr(&e, b"size")
                                    .and_then(|v| v.parse().ok())
                                    .unwrap_or(0),
                                ty: attr(&e, b"type").unwrap_or_default(),
                                default: attr(&e, b"default"),
                                modifier: attr(&e, b"modifier").and_then(|m| {
                                    let (kind, arg) = match m.split_once('(') {
                                        Some((k, a)) => (k.to_string(), a.trim_end_matches(')')),
                                        None => (m, ""),
                                    };
                                    Some((kind, arg.parse().unwrap_or(0)))
                                }),
                            });
                        }
                    }
                    b"enum" => {
                        cur_enum = Some((attr(&e, b"name").unwrap_or_default(), Vec::new()));
                    }
                    b"value" => {
                        if let Some((_, values)) = cur_enum.as_mut() {
                            if let (Some(n), Some(v)) =
                                (attr(&e, b"name"), attr(&e, b"value"))
                            {
                                if let Ok(v) = v.parse() {
                                    values.push((n, v));
                                }
                            }
                        }
                    }
                    _ => {}
                },
                Ok(Event::End(e)) => match e.name().as_ref() {
                    b"struct" => {
                        if let Some(s) = cur_struct.take() {
                            self.structs.insert(s.name.clone(), s);
                        }
                    }
                    b"enum" => {
                        if let Some((name, values)) = cur_enum.take() {
                            self.enums.entry(name).or_default().extend(values);
                        }
                    }
                    _ => {}
                },
                Ok(Event::Eof) => break,
                Err(err) => panic!("genxml parse error: {err}"),
                _ => {}
            }
        }
    }

    pub fn enum_value(&self, ty: &str, name: &str) -> Option<u64> {
        self.enums
            .get(ty)?
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    }

    /// Pack a struct. Values are either numbers or enum names; fields with a
    /// default may be omitted. Returns the encoded little-endian words.
    pub fn pack(
        &self,
        struct_name: &str,
        values: &[(&str, Value)],
    ) -> Result<Vec<u32>, String> {
        let def = self
            .structs
            .get(struct_name)
            .ok_or_else(|| format!("unknown struct {struct_name}"))?;

        let mut max_bit = 0u32;
        for f in &def.fields {
            max_bit = max_bit.max(f.start + f.size);
        }
        let n_words = def.size.unwrap_or(max_bit.div_ceil(32)) as usize;
        let mut words = vec![0u32; n_words.max(max_bit.div_ceil(32) as usize)];

        for f in &def.fields {
            let raw = if let Some((_, v)) = values.iter().find(|(n, _)| *n == f.name) {
                match v {
                    Value::Num(n) => *n,
                    Value::Name(s) => self
                        .enum_value(&f.ty, s)
                        .ok_or_else(|| format!("unknown enum {}::{s}", f.ty))?,
                }
            } else if let Some(d) = &f.default {
                match d.as_str() {
                    "true" => 1,
                    "false" => 0,
                    _ => self.enum_value(&f.ty, d).or_else(|| d.parse().ok()).ok_or_else(
                        || format!("cannot resolve default {d:?} for {}", f.name),
                    )?,
                }
            } else {
                return Err(format!("missing field {} on {struct_name}", f.name));
            };

            let stored = match &f.modifier {
                Some((kind, arg)) => match kind.as_str() {
                    "minus" => raw.wrapping_sub(*arg as u64),
                    "shr" => raw >> arg,
                    "log2" => (raw as f64).log2() as u64,
                    other => return Err(format!("unsupported modifier {other}")),
                },
                None => raw,
            };

            if f.size < 64 && stored >= (1u64 << f.size) {
                return Err(format!(
                    "value {stored:#x} does not fit field {} ({} bits)",
                    f.name, f.size
                ));
            }
            for i in 0..f.size {
                if (stored >> i) & 1 != 0 {
                    let bit = f.start + i;
                    words[(bit / 32) as usize] |= 1 << (bit % 32);
                }
            }
        }
        Ok(words)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Value<'a> {
    Num(u64),
    Name(&'a str),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framebuffer_pointer() {
        let g = GenXml::load();
        // Type defaults to true, render target count is stored minus 1 and the
        // pointer is stored shifted right by 6.
        let words = g
            .pack(
                "Framebuffer pointer",
                &[
                    ("Render target count", Value::Num(1)),
                    ("Pointer", Value::Num(0x1234000)),
                    ("ZS CRC Extension present", Value::Num(0)),
                ],
            )
            .unwrap();
        assert_eq!(words[0], 0x1234001);
        assert_eq!(words[1..], [0]);
    }

    #[test]
    fn fragment_register_map() {
        let g = GenXml::load();
        // The fragment job state is described by the FRAGMENT SR enum.
        let regs = &g.enums["FRAGMENT SR"];
        let get = |n: &str| regs.iter().find(|(name, _)| name == n).unwrap().1;
        assert_eq!(get("FBD_POINTER"), 40);
        assert_eq!(get("BBOX_MIN"), 42);
        assert_eq!(get("BBOX_MAX"), 43);
    }

    #[test]
    fn shader_environment() {
        let g = GenXml::load();
        let words = g
            .pack(
                "Shader Environment",
                &[
                    ("Attribute offset", Value::Num(0)),
                    ("FAU count", Value::Num(8)),
                    ("Resources", Value::Num(0x1000)),
                    ("Shader", Value::Num(0x800000002000)),
                    ("Thread storage", Value::Num(0x2000)),
                    ("FAU", Value::Num(0x3000)),
                ],
            )
            .unwrap();
        assert_eq!(words[1] & 0xff, 8); // FAU count at word 1
        assert_eq!(words[8], 0x1000); // Resources at word 8
        assert_eq!(words[10] as u64 | ((words[11] as u64) << 32), 0x800000002000);
        assert_eq!(words[14], 0x3000); // FAU at word 14
    }

    #[test]
    fn framebuffer_parameters_width_height() {
        let g = GenXml::load();
        let def = g.structs.get("Framebuffer Parameters").unwrap();
        // Width/Height live at word 8, stored minus one.
        let mut values: Vec<(&str, Value)> = Vec::new();
        for f in &def.fields {
            if f.name == "Width" || f.name == "Height" {
                continue;
            }
            if let Some(d) = &f.default {
                let _ = d;
                continue;
            }
            // Fill required fields with a value that encodes to zero.
            let raw = match &f.modifier {
                Some((kind, arg)) => match kind.as_str() {
                    "minus" => *arg as u64,
                    "log2" => 1,
                    _ => 0,
                },
                None => 0,
            };
            values.push((f.name.as_str(), Value::Num(raw)));
        }
        let words = g
            .pack(
                "Framebuffer Parameters",
                &values
                    .iter()
                    .cloned()
                    .chain([
                        ("Width", Value::Num(800)),
                        ("Height", Value::Num(600)),
                    ])
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        assert_eq!(words[8] & 0xffff, 799);
        assert_eq!((words[8] >> 16) & 0xffff, 599);
    }
}
