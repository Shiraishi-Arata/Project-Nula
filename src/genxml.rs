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
    pub exact: Option<String>,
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
                                exact: attr(&e, b"exact"),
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
    /// default may be omitted. Nested struct fields are addressed with
    /// dotted names ("Writeback buffer.Base"). Returns little-endian words.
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
        self.struct_extent(def, 0, &mut max_bit);
        let n_words = def
            .size
            .map(|w| w as usize)
            .unwrap_or(0)
            .max(max_bit.div_ceil(32) as usize);
        let mut words = vec![0u32; n_words];

        self.pack_fields(def, values, "", 0, &mut words)?;
        Ok(words)
    }

    /// Decode words into (dotted field name, value) pairs for a struct.
    pub fn unpack(
        &self,
        struct_name: &str,
        words: &[u32],
    ) -> Result<Vec<(String, u64)>, String> {
        let def = self
            .structs
            .get(struct_name)
            .ok_or_else(|| format!("unknown struct {struct_name}"))?;
        let mut out = Vec::new();
        self.unpack_fields(def, words, "", 0, &mut out)?;
        Ok(out)
    }

    fn unpack_fields(
        &self,
        def: &StructDef,
        words: &[u32],
        prefix: &str,
        base: u32,
        out: &mut Vec<(String, u64)>,
    ) -> Result<(), String> {
        for f in &def.fields {
            let path = format!("{prefix}{}", f.name);
            if let Some(sub) = self.structs.get(&f.ty) {
                self.unpack_fields(sub, words, &format!("{path}."), base + f.start, out)?;
                continue;
            }
            let mut val = 0u64;
            for i in 0..f.size {
                let bit = base + f.start + i;
                let word = *words
                    .get((bit / 32) as usize)
                    .ok_or_else(|| format!("word out of range for {path}"))?;
                if (word >> (bit % 32)) & 1 != 0 {
                    val |= 1 << i;
                }
            }
            out.push((path, val));
        }
        Ok(())
    }

    /// Like `pack`, but every field without an exact value or default and not
    /// supplied gets a value that encodes to zero.  Useful for bring-up of
    /// large descriptors where unknown fields are meant to be zero.
    pub fn pack_with_zero_defaults(
        &self,
        struct_name: &str,
        values: &[(&str, Value)],
    ) -> Result<Vec<u32>, String> {
        let mut filled: Vec<(String, Value)> =
            values.iter().map(|(n, v)| (n.to_string(), *v)).collect();
        let def = self
            .structs
            .get(struct_name)
            .ok_or_else(|| format!("unknown struct {struct_name}"))?;
        self.fill_zeros(def, "", &mut filled)?;
        let refs: Vec<(&str, Value)> =
            filled.iter().map(|(n, v)| (n.as_str(), *v)).collect();
        self.pack(struct_name, &refs)
    }

    fn fill_zeros(
        &self,
        def: &StructDef,
        prefix: &str,
        out: &mut Vec<(String, Value)>,
    ) -> Result<(), String> {
        for f in &def.fields {
            let path = format!("{prefix}{}", f.name);
            if let Some(sub) = self.structs.get(&f.ty) {
                self.fill_zeros(sub, &format!("{path}."), out)?;
            } else if f.exact.is_none()
                && f.default.is_none()
                && !out.iter().any(|(n, _)| *n == path)
            {
                let raw = match &f.modifier {
                    Some((kind, arg)) => match kind.as_str() {
                        "minus" => *arg as u64,
                        "log2" => 1,
                        _ => 0,
                    },
                    None => 0,
                };
                out.push((path, Value::Num(raw)));
            }
        }
        Ok(())
    }

    fn struct_extent(&self, def: &StructDef, base: u32, max_bit: &mut u32) {
        for f in &def.fields {
            let end = base + f.start + f.size;
            *max_bit = (*max_bit).max(end);
        }
    }

    fn lookup<'a>(&self, values: &'a [(&str, Value)], path: &str) -> Option<Value<'a>> {
        values
            .iter()
            .find(|(n, _)| *n == path)
            .map(|(_, v)| match v {
                Value::Num(n) => Value::Num(*n),
                Value::Name(s) => Value::Name(s),
            })
    }

    fn resolve(&self, ty: &str, v: Value) -> Result<u64, String> {
        match v {
            Value::Num(n) => Ok(n),
            Value::Name(s) => self
                .enum_value(ty, s)
                .ok_or_else(|| format!("unknown enum {ty}::{s}")),
        }
    }

    fn pack_fields(
        &self,
        def: &StructDef,
        values: &[(&str, Value)],
        prefix: &str,
        base: u32,
        words: &mut [u32],
    ) -> Result<(), String> {
        for f in &def.fields {
            let path = format!("{prefix}{}", f.name);
            if let Some(sub) = self.structs.get(&f.ty) {
                self.pack_fields(sub, values, &format!("{path}."), base + f.start, words)?;
                continue;
            }
            let raw = if let Some(exact) = &f.exact {
                self.enum_value(&f.ty, exact)
                    .or_else(|| exact.parse().ok())
                    .ok_or_else(|| {
                        format!("{exact:?} is neither an enum value of {} nor a number", f.ty)
                    })?
            } else if let Some(v) = self.lookup(values, &path) {
                self.resolve(&f.ty, v)?
            } else if let Some(d) = &f.default {
                match d.as_str() {
                    "true" => 1,
                    "false" => 0,
                    _ => self
                        .enum_value(&f.ty, d)
                        .or_else(|| d.parse().ok())
                        .ok_or_else(|| {
                            format!("cannot resolve default {d:?} for {path}")
                        })?,
                }
            } else {
                return Err(format!("missing field {path} on {}", def.name));
            };

            let stored = match &f.modifier {
                Some((kind, arg)) => match kind.as_str() {
                    "minus" => raw.wrapping_sub(*arg as u64),
                    "shr" => raw >> arg,
                    "log2" => (raw as f64).log2() as u64,
                    "align" => raw >> (*arg as u64).trailing_zeros(),
                    other => return Err(format!("unsupported modifier {other}")),
                },
                None => raw,
            };

            if f.size < 64 && stored >= (1u64 << f.size) {
                return Err(format!(
                    "value {stored:#x} does not fit field {path} ({} bits)",
                    f.size
                ));
            }
            for i in 0..f.size {
                if (stored >> i) & 1 != 0 {
                    let bit = base + f.start + i;
                    words[(bit / 32) as usize] |= 1 << (bit % 32);
                }
            }
        }
        Ok(())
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
    fn decode_reference_cs_words() {
        let g = GenXml::load();
        // HEAP_SET with the heap context address in register pair 92, from the
        // reference driver's queue dump.
        let fields = g.unpack("CS HEAP_SET", &[0, 0x3000_5c00]).unwrap();
        let addr = fields.iter().find(|(n, _)| n == "Address").unwrap().1;
        assert_eq!(addr, 92);

        // WAIT with scoreboard mask 2.
        let fields = g.unpack("CS WAIT", &[0x0002_0000, 0x0300_0000]).unwrap();
        let mask = fields.iter().find(|(n, _)| n == "Wait Mask").unwrap().1;
        assert_eq!(mask, 2);
    }

    #[test]
    fn reference_sb_setup_matches_driver() {
        // The reference init stream assigns scoreboard iterator slots 3..7:
        // WAIT until the slot is free, then SET_SB_ENTRY(slot, LS).
        // Words captured from a live PanVK ring (docs/reference-stream.md).
        let g = GenXml::load();
        let mut got: Vec<u64> = Vec::new();
        let mut push = |words: &[u32]| {
            for pair in words.chunks(2) {
                got.push((pair[0] as u64) | ((pair[1] as u64) << 32));
            }
        };
        for slot in 3..=7u64 {
            let wait = g
                .pack("CS WAIT", &[("Wait Mask", Value::Num(1 << slot))])
                .unwrap();
            let set = g
                .pack(
                    "CS SET_SB_ENTRY",
                    &[
                        ("Endpoint entry", Value::Num(slot)),
                        ("Other Entry", Value::Num(0)),
                    ],
                )
                .unwrap();
            push(&wait);
            push(&set);
        }
        assert_eq!(
            got,
            vec![
                0x03000000_00080000u64,
                0x17000000_00000003,
                0x03000000_00100000,
                0x17000000_00000004,
                0x03000000_00200000,
                0x17000000_00000005,
                0x03000000_00400000,
                0x17000000_00000006,
                0x03000000_00800000,
                0x17000000_00000007,
            ]
        );
    }

    #[test]
    fn reference_branch_loop() {
        // Captured from the reference ring: the per-slot loop counter.
        let g = GenXml::load();
        let branch = g
            .pack(
                "CS BRANCH",
                &[
                    ("Offset", Value::Num(3)),
                    ("Condition", Value::Name("Nequal")),
                    ("Value", Value::Num(69)),
                ],
            )
            .unwrap();
        let add = g
            .pack(
                "CS ADD_IMM32",
                &[
                    ("Immediate", Value::Num(((-3i64) as u64) & 0xffff_ffff)),
                    ("Source", Value::Num(68)),
                    ("Destination", Value::Num(69)),
                ],
            )
            .unwrap();
        let to_u64 = |w: &[u32]| (w[0] as u64) | ((w[1] as u64) << 32);
        assert_eq!(to_u64(&branch), 0x16004500_30000003u64);
        assert_eq!(to_u64(&add), 0x10454400_fffffffd);

        // And the loop-back branch to the start of the stream.
        let back = g
            .pack(
                "CS BRANCH",
                &[
                    ("Offset", Value::Num(0x13)),
                    ("Condition", Value::Name("Always")),
                    ("Value", Value::Num(0)),
                ],
            )
            .unwrap();
        assert_eq!(to_u64(&back), 0x16000000_60000013);
    }

    #[test]
    fn reference_sync_wait64_and_exception_handler() {
        // Captured from the fragment ring right before RUN_FRAGMENT.
        let g = GenXml::load();
        let wait = g
            .pack(
                "CS SYNC_WAIT64",
                &[
                    ("Error Reject", Value::Num(0)),
                    ("Condition", Value::Name("Greater")),
                    ("Data", Value::Num(68)),
                    ("Address", Value::Num(66)),
                ],
            )
            .unwrap();
        let to_u64 = |w: &[u32]| (w[0] as u64) | ((w[1] as u64) << 32);
        assert_eq!(to_u64(&wait), 0x35004244_10000000u64);

        let exc = g
            .pack(
                "CS SET_EXCEPTION_HANDLER",
                &[
                    ("Exception Type", Value::Name("Tiler OOM")),
                    ("Address", Value::Num(66)),
                    ("Length", Value::Num(68)),
                ],
            )
            .unwrap();
        assert_eq!(to_u64(&exc), 0x19004244_00000002);
    }

    #[test]
    fn reference_load_store_multiple() {
        // Captured from the reference ring: register-window accesses that read
        // from and write to the subqueue context pointer in r90:91.
        let g = GenXml::load();
        let load = g
            .pack(
                "CS LOAD_MULTIPLE",
                &[
                    ("Offset", Value::Num(0)),
                    ("Mask", Value::Num(3)),
                    ("Address", Value::Num(90)),
                    ("Base Register", Value::Num(66)),
                ],
            )
            .unwrap();
        let store = g
            .pack(
                "CS STORE_MULTIPLE",
                &[
                    ("Offset", Value::Num(0)),
                    ("Mask", Value::Num(0xffff)),
                    ("Address", Value::Num(40)),
                    ("Base Register", Value::Num(66)),
                ],
            )
            .unwrap();
        let to_u64 = |w: &[u32]| (w[0] as u64) | ((w[1] as u64) << 32);
        assert_eq!(to_u64(&load), 0x14425a00_00030000u64);
        assert_eq!(to_u64(&store), 0x15422800_ffff0000u64);
    }

    #[test]
    fn cs_run_and_finish_fragment() {
        let g = GenXml::load();
        let run = g
            .pack(
                "CS RUN_FRAGMENT",
                &[
                    ("Enable TEM", Value::Num(0)),
                    ("Tile Order", Value::Name("Z Order")),
                ],
            )
            .unwrap();
        assert_eq!((run[1] >> 24) & 0xff, 7); // opcode RUN_FRAGMENT in word 1

        let finish = g
            .pack(
                "CS FINISH_FRAGMENT",
                &[
                    ("Increment Fragment Completed", Value::Num(1)),
                    ("Wait Mask", Value::Num(0)),
                    ("First Heap Chunk", Value::Num(0)),
                    ("Last Heap Chunk", Value::Num(0)),
                    ("Signal slot", Value::Num(0)),
                ],
            )
            .unwrap();
        assert_eq!(finish[0] & 1, 1);
        assert_eq!((finish[1] >> 24) & 0xff, 11); // opcode FINISH_FRAGMENT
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
    fn render_target_nested_buffer() {
        let g = GenXml::load();
        let words = g
            .pack(
                "RGB Render Target",
                &[
                    ("Writeback Mode", Value::Name("Compat")),
                    ("Internal Buffer Offset", Value::Num(0)),
                    ("Dithered Clear", Value::Num(0)),
                    ("Internal Format", Value::Num(0)),
                    ("Write Enable", Value::Num(1)),
                    ("Writeback Format", Value::Num(0)),
                    ("Writeback Float Format", Value::Num(0)),
                    ("Writeback Block Format", Value::Num(0)),
                    ("Writeback MSAA", Value::Num(0)),
                    ("sRGB", Value::Num(0)),
                    ("Dithering Enable", Value::Num(0)),
                    ("Swizzle", Value::Num(0)),
                    ("Downscale Mode", Value::Num(0)),
                    ("Clean Tile Write Enable", Value::Num(0)),
                    ("Writeback buffer.Base", Value::Num(0x40000000)),
                    ("Writeback buffer.Row Stride", Value::Num(1280 * 4)),
                    ("Writeback buffer.Surface Stride", Value::Num(1280 * 720 * 4)),
                    ("Clear.Color 0", Value::Num(0)),
                    ("Clear.Color 1", Value::Num(0)),
                    ("Clear.Color 2", Value::Num(0)),
                    ("Clear.Color 3", Value::Num(0)),
                ],
            )
            .unwrap();
        // Write Enable is bit 0 of word 1.
        assert_eq!(words[1] & 1, 1);
        // Nested RT Buffer: Base at word 8, Row Stride at word 10.
        assert_eq!(words[8], 0x40000000);
        assert_eq!(words[10], 1280 * 4);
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
