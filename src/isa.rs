//! Parser for the Arm Valhall ISA description (`isa-v9-v14.xml`).
//!
//! The XML is the hardware specification: every instruction variant lists its
//! fields with bit positions and widths, and every enum type lists the encoded
//! values. The assembler is driven by this data instead of hand-copied tables.

use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;

/// Architecture this driver targets (Mali-G610 is Valhall v10).
pub const TARGET_ARCH: u32 = 10;

#[derive(Clone, Debug)]
pub struct FieldDef {
    pub name: String,
    pub pos: u32,
    pub width: u32,
    pub ty: String,
    pub exact: Option<String>,
    pub default: Option<String>,
}

#[derive(Clone, Debug)]
pub struct InstructionDef {
    pub name: String,
    pub variant: Option<String>,
    pub since: u32,
    pub until: u32,
    pub fields: Vec<FieldDef>,
}

#[derive(Clone, Debug)]
pub struct EnumDef {
    pub since: u32,
    pub until: u32,
    pub values: HashMap<String, u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Isa {
    pub instructions: Vec<InstructionDef>,
    pub enums: HashMap<String, Vec<EnumDef>>,
}

fn attr(e: &quick_xml::events::BytesStart, key: &[u8]) -> Option<String> {
    for a in e.attributes().flatten() {
        if a.key.as_ref() == key {
            return Some(String::from_utf8_lossy(&a.value).to_string());
        }
    }
    None
}

fn num(s: Option<String>, default: u32) -> u32 {
    s.and_then(|v| v.parse().ok()).unwrap_or(default)
}

impl Isa {
    pub fn from_xml(xml: &str) -> Isa {
        let mut reader = Reader::from_str(xml);
        let mut isa = Isa::default();
        let mut cur_instr: Option<InstructionDef> = None;
        let mut cur_enum: Option<(String, EnumDef)> = None;

        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.name().as_ref() {
                    b"instruction" => {
                        cur_instr = Some(InstructionDef {
                            name: attr(&e, b"name").unwrap_or_default(),
                            variant: attr(&e, b"variant"),
                            since: num(attr(&e, b"since"), 0),
                            until: num(attr(&e, b"until"), 99),
                            fields: Vec::new(),
                        });
                    }
                    b"field" => {
                        if let Some(instr) = cur_instr.as_mut() {
                            instr.fields.push(FieldDef {
                                name: attr(&e, b"name").unwrap_or_default(),
                                pos: num(attr(&e, b"pos"), 0),
                                width: num(attr(&e, b"width"), 0),
                                ty: attr(&e, b"type").unwrap_or_default(),
                                exact: attr(&e, b"exact"),
                                default: attr(&e, b"default"),
                            });
                        }
                    }
                    b"enum" => {
                        cur_enum = Some((
                            attr(&e, b"name").unwrap_or_default(),
                            EnumDef {
                                since: num(attr(&e, b"since"), 0),
                                until: num(attr(&e, b"until"), 99),
                                values: HashMap::new(),
                            },
                        ));
                    }
                    b"value" => {
                        if let Some((_, en)) = cur_enum.as_mut() {
                            if let (Some(n), Some(v)) = (attr(&e, b"name"), attr(&e, b"value")) {
                                if let Ok(v) = v.parse() {
                                    en.values.insert(n, v);
                                }
                            }
                        }
                    }
                    _ => {}
                },
                Ok(Event::End(e)) => match e.name().as_ref() {
                    b"instruction" => {
                        if let Some(instr) = cur_instr.take() {
                            isa.instructions.push(instr);
                        }
                    }
                    b"enum" => {
                        if let Some((name, en)) = cur_enum.take() {
                            isa.enums.entry(name).or_default().push(en);
                        }
                    }
                    _ => {}
                },
                Ok(Event::Eof) => break,
                Err(err) => panic!("ISA XML parse error: {err}"),
                _ => {}
            }
        }

        isa
    }

    pub fn load() -> Isa {
        Self::from_xml(include_str!("../isa/isa-v9-v14.xml"))
    }

    pub fn instruction(&self, name: &str, variant: Option<&str>) -> Option<&InstructionDef> {
        self.instructions.iter().find(|i| {
            i.name == name
                && i.variant.as_deref() == variant
                && i.since <= TARGET_ARCH
                && TARGET_ARCH <= i.until
        })
    }

    pub fn enum_value(&self, ty: &str, name: &str) -> Option<u64> {
        let defs = self.enums.get(ty)?;
        for def in defs {
            if def.since <= TARGET_ARCH && TARGET_ARCH <= def.until {
                if let Some(v) = def.values.get(name) {
                    return Some(*v);
                }
            }
        }
        None
    }
}
