//! The pull reader of the XML parts of xlsx and ods, over
//! `quick-xml` (spec §4.6, §9.1).
//!
//! Elements and attributes are matched by namespace URI and local name,
//! never by prefix. The text comes with the line ends and the references of
//! XML 1.0 resolved. `quick-xml` has no limit of its own: the bytes of one
//! event count in the Memory Budget (spec §10.1).

use std::borrow::Cow;
use std::io::{self, BufRead, Read};

use quick_xml::Reader;
use quick_xml::encoding::DecodingReader;
pub(crate) use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesDecl, BytesRef, BytesStart, Event};
use quick_xml::name::{NamespaceResolver, PrefixDeclaration, QName, ResolveResult};

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

use crate::memory::{Charge, MemoryBudget};
use crate::xlsx::transitional_namespace;
use crate::{Error, ErrorKind, Location, Result};

/// The most elements open at once (spec §9.1): the stack of open elements
/// would otherwise grow with the part.
pub(crate) const MAX_DEPTH: usize = 256;

/// A pull reader of one XML part. With `RAW` it keeps the original text of
/// each event: a constant, so that the Readers do not pay for it.
pub(crate) struct XmlReader<R, const RAW: bool = false> {
    /// UTF-16 reaches the parser as UTF-8.
    xml: Reader<Budgeted<DecodingReader<R>, RAW>>,
    /// The namespaces of the open elements. Not an `NsReader`, which walks
    /// the attributes of every element in search of declarations.
    resolver: NamespaceResolver,
    /// The bytes of the current event.
    buf: Vec<u8>,
    /// The capacity of `buf` in the Memory Budget.
    charge: Charge,
    /// The names of the open elements, which quick-xml keeps in a string
    /// to match the end tags, and their xmlns declarations, which it copies
    /// to resolve the prefixes: twice their bytes, as the strings grow by
    /// doubling.
    names: Charge,
    /// What each open element counts in `names`, given back at its end.
    open: [usize; MAX_DEPTH],
    /// The name of the part, for the errors.
    part: String,
    /// The elements open now.
    depth: usize,
    /// Whether the root element has closed.
    root_closed: bool,
    /// Whether the last event opened an element with an end tag of its own:
    /// its content comes next in the source.
    at_content: bool,
}

/// An event of an [`XmlReader`].
pub(crate) enum XmlEvent<'a> {
    /// An element opens; an empty element opens and then closes.
    Start(Element<'a>),
    /// The innermost open element closes.
    End,
    /// A piece of text: the text of an element can come in several pieces.
    Text(Cow<'a, str>),
    /// What the readers never need: declarations, comments, processing
    /// instructions.
    Other,
    /// The end of the part.
    Eof,
}

/// An element that opens, with its attributes.
pub(crate) struct Element<'a> {
    start: BytesStart<'a>,
    resolver: &'a NamespaceResolver,
    part: &'a str,
    self_closing: bool,
}

impl<R: BufRead> XmlReader<R> {
    /// A reader of the part `part`, read from `source`.
    pub(crate) fn new(source: R, part: &str) -> Self {
        Self::from_source(source, part, Vec::new())
    }

    /// A reader like [`XmlReader::new`] that also keeps the original text of
    /// each event, for [`XmlReader::raw`], in UTF-8 (spec §9.6).
    ///
    /// # Errors
    ///
    /// As [`XmlReader::next`], if reading fails.
    pub(crate) fn keeping_raw(
        mut source: R,
        part: &str,
    ) -> Result<XmlReader<io::Chain<io::Cursor<Vec<u8>>, R>, true>> {
        // `DecodingReader` drops the byte order mark: a UTF-8 one is part of
        // the original text, a UTF-16 one goes with the encoding.
        let mut head = Vec::new();
        source
            .by_ref()
            .take(UTF8_BOM.len() as u64)
            .read_to_end(&mut head)
            .map_err(|error| xml_error(part, 0, error.into()))?;
        let raw = if head == UTF8_BOM {
            head.clone()
        } else {
            Vec::new()
        };
        let source = io::Cursor::new(head).chain(source);
        Ok(XmlReader::from_source(source, part, raw))
    }
}

impl<R: BufRead> XmlReader<R, true> {
    /// The original text of the last event, delimiters included: the texts of
    /// all the events are the whole part. A UTF-8 byte order mark comes with
    /// the first event, and the `End` of an empty element has none, as its
    /// `Start` has all of it.
    pub(crate) fn raw(&self) -> &[u8] {
        &self.xml.get_ref().raw
    }
}

impl<R: BufRead, const RAW: bool> XmlReader<R, RAW> {
    fn from_source(source: R, part: &str, raw: Vec<u8>) -> Self {
        let mut xml = Reader::from_reader(Budgeted {
            inner: DecodingReader::new(source),
            left: 0,
            raw,
        });
        let config = xml.config_mut();
        config.expand_empty_elements = true;
        config.check_end_names = true;
        Self {
            xml,
            resolver: NamespaceResolver::default(),
            buf: Vec::new(),
            charge: Charge::default(),
            names: Charge::default(),
            open: [0; MAX_DEPTH],
            part: part.to_owned(),
            depth: 0,
            root_closed: false,
            at_content: false,
        }
    }

    /// Gives the parser the room of the event that starts at `began`, and
    /// returns how many buffers keep it.
    fn make_room(&mut self, budget: &mut MemoryBudget, began: u64) -> Result<usize> {
        // The original text is a second buffer. At the first event it has the
        // byte order mark.
        let (mut copies, mut held) = (1, 0);
        if RAW {
            let raw = &mut self.xml.get_mut().raw;
            if began > 0 {
                raw.clear();
            }
            (copies, held) = (2, raw.capacity());
        }
        // The buffers stay accounted until `release`; the bound counted for
        // the previous event becomes their exact capacity.
        let held = self.buf.capacity() + held;
        settle(&mut self.charge, budget, held, &self.part)?;
        // A buffer can grow to twice the bytes it holds, so an event may take
        // half of the room for each: the buffers it already has plus what is
        // free.
        let room = budget
            .limit()
            .saturating_sub(budget.used())
            .saturating_add(self.charge.bytes());
        self.xml.get_mut().left = room / (2 * copies);
        Ok(copies)
    }

    /// The next event.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for XML that is not well formed,
    /// [`ErrorKind::MemoryBudgetExceeded`] for an event that does not fit
    /// in `budget`, [`ErrorKind::Io`] if reading fails.
    pub(crate) fn next(&mut self, budget: &mut MemoryBudget) -> Result<XmlEvent<'_>> {
        self.buf.clear();
        self.at_content = false;
        let began = self.xml.buffer_position();
        let copies = self.make_room(budget, began)?;
        let event = match self.xml.read_event_into(&mut self.buf) {
            Ok(Event::Start(start)) => {
                open_scope(&mut self.resolver, &start)
                    .map_err(|error| xml_error(&self.part, self.xml.error_position(), error))?;
                Event::Start(start)
            }
            Ok(event) => event,
            Err(error) => {
                return Err(xml_error(&self.part, self.xml.error_position(), error));
            }
        };
        let position = self.xml.buffer_position();
        // The event borrows the buffer, so its capacity cannot be read here:
        // a Vec grown by doubling holds at most twice the bytes read, which
        // fit by `room`.
        let bound = usize::try_from(position - began)
            .unwrap_or(usize::MAX)
            .saturating_mul(2 * copies)
            .max(self.charge.bytes());
        settle(&mut self.charge, budget, bound, &self.part)?;
        let corrupt = |why: &str| {
            Error::new(
                ErrorKind::Corrupt,
                format!("the XML is not well formed: {why}"),
            )
            .with_location(
                Location::default()
                    .with_part(&self.part)
                    .with_offset(position),
            )
        };
        // XML 1.0 §2.1: one root element, and text only inside it.
        let outside_root = self.depth == 0;
        Ok(match event {
            Event::Start(start) => {
                if self.root_closed {
                    return Err(corrupt("a second root element"));
                }
                if self.depth == MAX_DEPTH {
                    return Err(corrupt(&format!(
                        "more than {MAX_DEPTH} elements are open at once"
                    )));
                }
                let resolver = &self.resolver;
                // Namespaces in XML §5: every prefix is declared.
                if let (ResolveResult::Unknown(prefix), _) = resolver.resolve_element(start.name())
                {
                    return Err(corrupt(&format!("the prefix {prefix:?} is not declared")));
                }
                let bytes = 2 * (start.name().as_ref().len() + declarations(&start));
                self.names
                    .add(budget, bytes)
                    .map_err(|error| error.at_part(&self.part))?;
                self.open[self.depth] = bytes;
                self.depth += 1;
                // `<…>` is two bytes more than the content of the tag, `<…/>`
                // three.
                self.at_content = position.checked_sub(began) == Some(start.len() as u64 + 2);
                XmlEvent::Start(Element {
                    start,
                    resolver,
                    part: &self.part,
                    self_closing: !self.at_content,
                })
            }
            Event::End(_) => {
                // check_end_names: the element that opened is the innermost.
                self.depth = self.depth.saturating_sub(1);
                self.resolver.pop();
                self.names.give_back(budget, self.open[self.depth]);
                self.root_closed = self.depth == 0;
                XmlEvent::End
            }
            Event::Text(text) if outside_root => {
                if text.chars().all(|c| matches!(c, ' ' | '\t' | '\n' | '\r')) {
                    XmlEvent::Other
                } else {
                    return Err(corrupt("text outside the root element"));
                }
            }
            Event::Text(text) => XmlEvent::Text(text.xml10_content()),
            Event::CData(_) | Event::GeneralRef(_) if outside_root => {
                return Err(corrupt("text outside the root element"));
            }
            Event::CData(text) => XmlEvent::Text(text.xml10_content()),
            Event::GeneralRef(reference) => {
                XmlEvent::Text(resolve_reference(&reference, &self.part, position)?)
            }
            Event::Eof if self.depth > 0 || !self.root_closed => {
                return Err(corrupt("the part ends before its root element closes"));
            }
            Event::Eof => XmlEvent::Eof,
            Event::Decl(declaration) => {
                if let Some(why) = refused_encoding(&declaration) {
                    return Err(corrupt(&why));
                }
                if RAW {
                    declare_utf_8(&mut self.xml.get_mut().raw, &declaration);
                }
                XmlEvent::Other
            }
            _ => XmlEvent::Other,
        })
    }

    /// Skips the plain children at the start of the element just opened,
    /// `<name/>` or `<name>text</name>` without attributes or references,
    /// for a caller that has no use for them: [`XmlReader::next`] gives
    /// what comes after. A child that is not plain, not well formed or not
    /// whole in the input buffer is left to `next`, with its errors.
    ///
    /// # Errors
    ///
    /// As [`XmlReader::next`], if reading fails.
    pub(crate) fn skip_plain_children(&mut self) -> Result<()> {
        // Without room left in the event `Budgeted` fails: `next` gives it
        // room again.
        while self.at_content
            && self.depth < MAX_DEPTH
            && self.xml.get_ref().left > 0
            // The original text would lose them.
            && !RAW
        {
            let mut stream = self.xml.stream();
            let child = match stream.fill_buf() {
                Ok(available) => plain_child(available),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => None,
                Err(error) => {
                    return Err(xml_error(&self.part, stream.offset(), error.into()));
                }
            };
            let Some((name, len)) = child else {
                break;
            };
            // Namespaces in XML §5, as in `next`.
            let (namespace, _) = self.resolver.resolve_element(QName(name));
            if matches!(namespace, ResolveResult::Unknown(_)) {
                break;
            }
            stream.consume(len);
        }
        Ok(())
    }
}

/// Opens in `resolver` the scope of `start`, with its xmlns declarations.
fn open_scope(resolver: &mut NamespaceResolver, start: &BytesStart<'_>) -> quick_xml::Result<()> {
    // Almost no element has one, and the walk costs every Cell.
    if start.contains("xmlns") {
        resolver.push(start)?;
    } else {
        resolver.set_level(resolver.level().saturating_add(1));
    }
    Ok(())
}

/// Why the encoding of `declaration` cannot be read, if so: ECMA-376 Part 2
/// §6.2.5 a) allows UTF-8 or UTF-16 only, UTF-16 also under the labels of
/// its two byte orders.
fn refused_encoding(declaration: &BytesDecl<'_>) -> Option<String> {
    match declaration.encoding()? {
        Ok(name) => (!["UTF-8", "UTF-16", "UTF-16BE", "UTF-16LE"]
            .iter()
            .any(|label| name.eq_ignore_ascii_case(label)))
        .then(|| format!("the encoding {name:?} is neither UTF-8 nor UTF-16")),
        Err(error) => Some(error.to_string()),
    }
}

/// Makes `raw`, the text of `declaration`, say UTF-8 for a part in UTF-16,
/// which comes out in UTF-8 (spec §9.6).
fn declare_utf_8(raw: &mut Vec<u8>, declaration: &BytesDecl<'_>) {
    let Some(Ok(name)) = declaration.encoding() else {
        return;
    };
    if name.eq_ignore_ascii_case("UTF-8") {
        return;
    }
    let after = |from: usize, wanted: &[u8]| {
        raw.get(from..)?
            .windows(wanted.len())
            .position(|found| found == wanted)
            .map(|at| from + at)
    };
    if let Some(start) = after(0, b"encoding").and_then(|at| after(at, name.as_bytes())) {
        raw.splice(start..start + name.len(), *b"UTF-8");
    }
}

/// The name of the element that `bytes` start with and the bytes it takes,
/// if it is whole there, without attributes and with only text without
/// references in it.
fn plain_child(bytes: &[u8]) -> Option<(&str, usize)> {
    let tag = bytes.strip_prefix(b"<")?;
    let is_name = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_' | b'.');
    let (name, rest) = tag.split_at(tag.iter().position(|b| !is_name(b))?);
    let name = std::str::from_utf8(name).ok().filter(|n| !n.is_empty())?;
    let rest = if let Some(rest) = rest.strip_prefix(b"/>") {
        rest
    } else {
        let text = rest.strip_prefix(b">")?;
        let end = text.iter().position(|b| matches!(b, b'<' | b'&'))?;
        text.get(end..)?
            .strip_prefix(b"</")?
            .strip_prefix(name.as_bytes())?
            .strip_prefix(b">")?
    };
    Some((name, bytes.len() - rest.len()))
}

impl<R, const RAW: bool> XmlReader<R, RAW> {
    /// Gives back to `budget` the buffer of the events and frees it, and the
    /// names and declarations of the elements still open: the part is not
    /// read further.
    pub(crate) fn release(&mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
        self.names.clear(budget);
        self.buf = Vec::new();
        if RAW {
            self.xml.get_mut().raw = Vec::new();
        }
    }
}

/// Brings `charge`, the buffer of the events of `part`, to `bytes`.
fn settle(charge: &mut Charge, budget: &mut MemoryBudget, bytes: usize, part: &str) -> Result<()> {
    if bytes > charge.bytes() {
        charge
            .add(budget, bytes - charge.bytes())
            .map_err(|error| error.at_part(part))
    } else {
        charge.give_back(budget, charge.bytes() - bytes);
        Ok(())
    }
}

/// The bytes that quick-xml copies of the xmlns declarations of `start`:
/// prefix and URI, plus 32 for the entry of each binding. The same walk as
/// `NamespaceResolver::push`, which keeps repeated declarations too.
fn declarations(start: &BytesStart<'_>) -> usize {
    // Almost no element has one, and the walk costs every Cell.
    if !start.contains("xmlns") {
        return 0;
    }
    start
        .attributes()
        .with_checks(false)
        .map_while(std::result::Result::ok)
        .filter_map(|attribute| {
            let prefix = attribute.key.as_namespace_binding()?;
            let prefix = match prefix {
                PrefixDeclaration::Default => 0,
                PrefixDeclaration::Named(name) => name.len(),
            };
            Some(prefix + attribute.value.len() + 32)
        })
        .sum()
}

/// The input of the parser, which stops an event at the bytes left.
struct Budgeted<R, const RAW: bool> {
    inner: R,
    /// The bytes the current event can still take.
    left: usize,
    /// With `RAW`, the bytes consumed for the current event.
    raw: Vec<u8>,
}

impl<R: BufRead, const RAW: bool> BufRead for Budgeted<R, RAW> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let left = self.left;
        let available = self.inner.fill_buf()?;
        if available.is_empty() {
            Ok(available)
        } else if left == 0 {
            Err(Error::new(
                ErrorKind::MemoryBudgetExceeded,
                "an XML event does not fit in the memory budget",
            )
            .into_io())
        } else {
            Ok(available.get(..left).unwrap_or(available))
        }
    }

    fn consume(&mut self, amount: usize) {
        // What `consume` drops is still buffered: the call reads nothing.
        if RAW && let Ok(available) = self.inner.fill_buf() {
            self.raw
                .extend_from_slice(available.get(..amount).unwrap_or(available));
        }
        self.left = self.left.saturating_sub(amount);
        self.inner.consume(amount);
    }
}

impl<R: BufRead, const RAW: bool> Read for Budgeted<R, RAW> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let available = self.fill_buf()?;
        let amount = available.len().min(out.len());
        out.get_mut(..amount)
            .unwrap_or_default()
            .copy_from_slice(available.get(..amount).unwrap_or_default());
        self.consume(amount);
        Ok(amount)
    }
}

impl Element<'_> {
    /// Whether the element is `local` in the namespace `namespace`.
    pub(crate) fn is(&self, namespace: &str, local: &str) -> bool {
        // The name first: to resolve the prefix costs more, and most
        // elements asked about are others.
        let name = self.start.name();
        name.local_name().as_ref() == local
            && in_namespace(&self.resolver.resolve_element(name).0, Some(namespace))
    }

    /// The value of the attribute `local` in the namespace `namespace` (none
    /// for an attribute without prefix), normalized as XML 1.0 §3.3.3 says.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for attributes that are not well formed, or
    /// with a prefix that is not declared (Namespaces in XML §5).
    pub(crate) fn attribute(
        &self,
        namespace: Option<&str>,
        local: &str,
    ) -> Result<Option<Cow<'_, str>>> {
        let [found] = self.attributes([(namespace, local)])?;
        self.value(found.as_ref())
    }

    /// The attributes `wanted`, each a namespace and a local name, in one
    /// walk that stops at the last one found: for an element that repeats
    /// for every Cell, where one [`Element::attribute`] each costs a walk
    /// each. [`Element::value`] gives their values.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] as [`Element::attribute`].
    pub(crate) fn attributes<const N: usize>(
        &self,
        wanted: [(Option<&str>, &str); N],
    ) -> Result<[Option<Attribute<'_>>; N]> {
        let mut found = [const { None }; N];
        let mut missing = N;
        for attribute in self.start.attributes() {
            let attribute = attribute.map_err(|error| self.corrupt(&error))?;
            let (resolved, name) = self.resolver.resolve_attribute(attribute.key);
            if let ResolveResult::Unknown(prefix) = resolved {
                return Err(self.corrupt(&format!("the prefix {prefix:?} is not declared")));
            }
            let slot = wanted
                .iter()
                .zip(&mut found)
                .find(|((namespace, local), _)| {
                    name.as_ref() == *local && in_namespace(&resolved, *namespace)
                });
            if let Some((_, slot @ None)) = slot {
                *slot = Some(attribute);
                missing -= 1;
                if missing == 0 {
                    break;
                }
            }
        }
        Ok(found)
    }

    /// The value of `attribute`, one of [`Element::attributes`], normalized
    /// as XML 1.0 §3.3.3 says.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a reference that is not well formed.
    pub(crate) fn value<'v>(
        &self,
        attribute: Option<&Attribute<'v>>,
    ) -> Result<Option<Cow<'v, str>>> {
        attribute
            .map(|attribute| attribute.normalized_value(quick_xml::XmlVersion::Implicit1_0))
            .transpose()
            .map_err(|error| self.corrupt(&why(&error)))
    }

    /// Whether the prefix of `name`, a qualified name in the value of an
    /// attribute such as `table:formula`, is bound to `namespace` here
    /// (Namespaces in XML §6.1): `false` without a prefix or for one that
    /// is not declared.
    pub(crate) fn prefix_is(&self, name: &str, namespace: &str) -> bool {
        let prefix = QName(name).prefix();
        prefix.is_some()
            && in_namespace(
                &self.resolver.resolve_prefix(prefix, false),
                Some(namespace),
            )
    }

    /// The name of the element as the part has it, prefix included.
    pub(crate) fn name(&self) -> &str {
        self.start.name().into_inner()
    }

    /// Whether the element is written `<…/>`: its `End` then has no text.
    pub(crate) fn is_self_closing(&self) -> bool {
        self.self_closing
    }

    /// The names, prefix included, and the values of the attributes as the
    /// part has them, references included, for values between `"`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for attributes that are not well formed.
    pub(crate) fn raw_attributes(&self) -> Result<Vec<(String, String)>> {
        self.start
            .attributes()
            .map(|attribute| {
                let attribute = attribute.map_err(|error| self.corrupt(&error))?;
                let value = attribute.value.replace('"', "&quot;");
                Ok((attribute.key.into_inner().to_owned(), value))
            })
            .collect()
    }

    /// The start tag of the element with its attributes as the part has
    /// them, without those of `drop` and of `set`, then with those of `set`;
    /// the names are without prefix. The values of `set` need no escape.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for attributes that are not well formed.
    pub(crate) fn start_tag(&self, drop: &[&str], set: &[(&str, &str)]) -> Result<String> {
        let mut tag = format!("<{}", self.name());
        for attribute in self.start.attributes() {
            let attribute = attribute.map_err(|error| self.corrupt(&error))?;
            let key: &str = attribute.key.into_inner();
            if drop.contains(&key) || set.iter().any(|(name, _)| *name == key) {
                continue;
            }
            // Raw, references included; a `"` can only come from a value
            // that was quoted with `'`.
            let value = attribute.value.replace('"', "&quot;");
            tag.extend([" ", key, "=\"", &value, "\""]);
        }
        for (name, value) in set {
            tag.extend([" ", name, "=\"", value, "\""]);
        }
        tag.push('>');
        Ok(tag)
    }

    fn corrupt(&self, error: &dyn std::fmt::Display) -> Error {
        Error::new(
            ErrorKind::Corrupt,
            format!("the XML is not well formed: {error}"),
        )
        .at_part(self.part)
    }
}

impl Element<'_> {
    /// A copy of the element that outlives the event, with its attributes
    /// already resolved and normalized; namespace declarations are left
    /// out.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] as [`Element::attribute`].
    pub(crate) fn to_owned_element(&self) -> Result<OwnedElement> {
        let (namespace, local) = self.resolver.resolve_element(self.start.name());
        let mut attributes = Vec::new();
        for attribute in self.start.attributes() {
            let attribute = attribute.map_err(|error| self.corrupt(&error))?;
            if attribute.key.as_namespace_binding().is_some() {
                continue;
            }
            let (resolved, name) = match self.resolver.resolve_attribute(attribute.key) {
                (ResolveResult::Unknown(prefix), _) => {
                    return Err(self.corrupt(&format!("the prefix {prefix:?} is not declared")));
                }
                resolved => resolved,
            };
            let value = attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map_err(|error| self.corrupt(&why(&error)))?;
            attributes.push((
                namespace_of(&resolved),
                name.as_ref().to_owned(),
                value.into_owned(),
            ));
        }
        Ok(OwnedElement {
            namespace: namespace_of(&namespace),
            local: local.as_ref().to_owned(),
            attributes,
        })
    }
}

/// The namespace URI of a resolved name, if it has one.
fn namespace_of(resolved: &ResolveResult<'_>) -> Option<String> {
    match resolved {
        ResolveResult::Bound(namespace) => Some(namespace.as_ref().to_owned()),
        _ => None,
    }
}

/// An element kept after its event: its namespace, local name and
/// attributes, each with its namespace, local name and value.
#[derive(Debug, Clone)]
pub(crate) struct OwnedElement {
    namespace: Option<String>,
    local: String,
    attributes: Vec<(Option<String>, String, String)>,
}

impl OwnedElement {
    /// The bytes of its strings and of its list of attributes, for the
    /// Memory Budget.
    pub(crate) fn bytes(&self) -> usize {
        let strings = |namespace: &Option<String>, local: &String| {
            namespace.as_ref().map_or(0, String::len) + local.len()
        };
        strings(&self.namespace, &self.local)
            + self.attributes.capacity() * size_of::<(Option<String>, String, String)>()
            + self
                .attributes
                .iter()
                .map(|(namespace, local, value)| strings(namespace, local) + value.len())
                .sum::<usize>()
    }
}

/// What a reader asks of an element: its name and its attributes, from an
/// [`Element`] of the current event or from an [`OwnedElement`].
pub(crate) trait Attributes {
    /// Whether the element is `local` in the namespace `namespace`.
    fn is(&self, namespace: &str, local: &str) -> bool;

    /// The value of the attribute `local` in the namespace `namespace` (none
    /// for an attribute without prefix).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for attributes that are not well formed.
    fn attribute(&self, namespace: Option<&str>, local: &str) -> Result<Option<Cow<'_, str>>>;
}

impl Attributes for Element<'_> {
    fn is(&self, namespace: &str, local: &str) -> bool {
        Element::is(self, namespace, local)
    }

    fn attribute(&self, namespace: Option<&str>, local: &str) -> Result<Option<Cow<'_, str>>> {
        Element::attribute(self, namespace, local)
    }
}

impl Attributes for OwnedElement {
    fn is(&self, namespace: &str, local: &str) -> bool {
        self.local == local && self.namespace.as_deref() == Some(namespace)
    }

    fn attribute(&self, namespace: Option<&str>, local: &str) -> Result<Option<Cow<'_, str>>> {
        Ok(self
            .attributes
            .iter()
            .find(|(found, name, _)| name == local && found.as_deref() == namespace)
            .map(|(_, _, value)| Cow::Borrowed(value.as_str())))
    }
}

/// Whether a resolved name is in `namespace` (none: without namespace); a
/// namespace of xlsx Strict is its Transitional one (spec §9.1).
fn in_namespace(resolved: &ResolveResult<'_>, namespace: Option<&str>) -> bool {
    match (resolved, namespace) {
        (ResolveResult::Bound(found), Some(wanted)) => {
            found.as_ref() == wanted || transitional_namespace(found.as_ref()) == Some(wanted)
        }
        (ResolveResult::Unbound, None) => true,
        _ => false,
    }
}

/// The text of a reference: a character reference or one of the five
/// entities of XML 1.0 §4.6.
fn resolve_reference<'a>(
    reference: &BytesRef<'_>,
    part: &str,
    position: u64,
) -> Result<Cow<'a, str>> {
    let corrupt = |why: String| {
        Error::new(
            ErrorKind::Corrupt,
            format!("the XML is not well formed: {why}"),
        )
        .with_location(Location::in_part(part).with_offset(position))
    };
    if let Some(c) = reference
        .resolve_char_ref()
        .map_err(|error| corrupt(error.to_string()))?
    {
        return Ok(Cow::Owned(c.to_string()));
    }
    let name: &str = reference;
    quick_xml::escape::resolve_predefined_entity(name)
        .map(Cow::Borrowed)
        .ok_or_else(|| corrupt(format!("the entity &{name}; is not defined")))
}

/// The xsd:boolean `text`, without the white space around that XML Schema
/// collapses; none if it is not one.
pub(crate) fn xsd_boolean(text: &str) -> Option<bool> {
    match text.trim() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// The ODF boolean `text` (ODF 1.4 Part 3 §18.3.3, a token of `true` or
/// `false`) without the white space around; none for any other value, which
/// reads as an attribute that is not there (spec §9.3).
pub(crate) fn odf_boolean(text: &str) -> Option<bool> {
    match text.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// The error of `quick-xml` at `position` in the part `part`.
fn xml_error(part: &str, position: u64, error: quick_xml::Error) -> Error {
    let location = Location::in_part(part).with_offset(position);
    match error {
        quick_xml::Error::Io(source) => match Error::carried_by(&source) {
            Some(carried) if carried.location().part().is_some() => carried,
            Some(carried) => carried.with_location(location),
            None => Error::new(ErrorKind::Io, "cannot read the XML")
                .with_source(source)
                .with_location(location),
        },
        other => Error::new(
            ErrorKind::Corrupt,
            format!("the XML is not well formed: {}", why(&other)),
        )
        .with_location(location),
    }
}

/// What is wrong: since 0.43 quick-xml says it in the source of the error
/// alone.
fn why(error: &quick_xml::Error) -> String {
    use quick_xml::Error as Xml;
    match error {
        Xml::Syntax(source) => format!("syntax error: {source}"),
        Xml::IllFormed(source) => format!("ill-formed document: {source}"),
        Xml::InvalidAttr(source) => format!("error while parsing attribute: {source}"),
        Xml::Encoding(source) => source.to_string(),
        Xml::Escape(source) => source.to_string(),
        Xml::Namespace(source) => source.to_string(),
        Xml::Io(_) => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read};

    use super::*;

    use crate::xlsx::package::{MAIN_NS as MAIN, RELATIONSHIPS_NS as RELATIONSHIPS};

    /// The events of `xml` as text: `<ns|name>`, `</>` and the text pieces
    /// joined.
    fn events(xml: &str) -> Result<Vec<String>> {
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(xml.as_bytes(), "xl/workbook.xml");
        let mut out = Vec::new();
        loop {
            match reader.next(&mut budget)? {
                XmlEvent::Start(element) => {
                    let name = if element.is(MAIN, "sheet") {
                        "main|sheet"
                    } else if element.is(MAIN, "workbook") {
                        "main|workbook"
                    } else {
                        "other"
                    };
                    out.push(format!("<{name}>"));
                }
                XmlEvent::End => out.push("</>".to_owned()),
                XmlEvent::Text(text) => match out.last_mut() {
                    Some(last) if last.starts_with('"') => {
                        last.pop();
                        last.push_str(&text);
                        last.push('"');
                    }
                    _ => out.push(format!("\"{text}\"")),
                },
                XmlEvent::Other => {}
                XmlEvent::Eof => return Ok(out),
            }
        }
    }

    // Spec §9.1: elements are matched by namespace URI and local name,
    // never by prefix.
    #[test]
    fn elements_match_by_namespace_not_prefix() {
        let xml = format!(
            r#"<?xml version="1.0"?><x:workbook xmlns:x="{MAIN}"><x:sheet/><sheet/><y:sheet xmlns:y="urn:other"/></x:workbook>"#
        );
        assert_eq!(
            events(&xml).unwrap(),
            [
                "<main|workbook>",
                "<main|sheet>",
                "</>",
                "<other>",
                "</>",
                "<other>",
                "</>",
                "</>"
            ]
        );
        let xml = format!(r#"<workbook xmlns="{MAIN}"><sheet></sheet></workbook>"#);
        assert_eq!(
            events(&xml).unwrap(),
            ["<main|workbook>", "<main|sheet>", "</>", "</>"]
        );
    }

    #[test]
    fn odf_booleans_are_only_true_and_false() {
        // Spec §9.3 (user decision in 8.17m): a token, trimmed; any other
        // value reads as an attribute that is not there.
        for (text, expected) in [
            ("true", Some(true)),
            ("false", Some(false)),
            (" true\t", Some(true)),
            ("\nfalse ", Some(false)),
            ("1", None),
            ("0", None),
            ("TRUE", None),
            ("", None),
        ] {
            assert_eq!(odf_boolean(text), expected, "{text:?}");
        }
    }

    // Spec §9.1; Namespaces in XML §6.3: an attribute without prefix has no
    // namespace, even under a default namespace.
    #[test]
    fn attributes_match_by_namespace() {
        let xml = format!(
            r#"<sheet xmlns="{MAIN}" xmlns:rel="{RELATIONSHIPS}" name="A &amp; B&#x21;" rel:id="rId1" id="plain"/>"#
        );
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(xml.as_bytes(), "xl/workbook.xml");
        let XmlEvent::Start(sheet) = reader.next(&mut budget).unwrap() else {
            panic!("no start");
        };
        assert_eq!(
            sheet.attribute(None, "name").unwrap().as_deref(),
            Some("A & B!")
        );
        assert_eq!(
            sheet
                .attribute(Some(RELATIONSHIPS), "id")
                .unwrap()
                .as_deref(),
            Some("rId1")
        );
        assert_eq!(
            sheet.attribute(None, "id").unwrap().as_deref(),
            Some("plain")
        );
        assert_eq!(sheet.attribute(Some(MAIN), "name").unwrap(), None);
        assert_eq!(sheet.attribute(None, "state").unwrap(), None);

        // Namespaces in XML §5: a prefix that is not declared.
        let mut reader = XmlReader::new(&b"<a x:b=\"1\"/>"[..], "xl/workbook.xml");
        let XmlEvent::Start(a) = reader.next(&mut budget).unwrap() else {
            panic!("no start");
        };
        let error = a.attribute(None, "c").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("xl/workbook.xml"));
    }

    // Several attributes in one walk give what `attribute` gives for each
    // (#827 11.5a).
    #[test]
    fn attributes_asked_together_read_as_one_at_a_time() {
        let read = |xml: &str| -> Result<Vec<Option<String>>> {
            let mut budget = crate::memory::budget();
            let mut reader = XmlReader::new(xml.as_bytes(), "xl/workbook.xml");
            let XmlEvent::Start(element) = reader.next(&mut budget)? else {
                panic!("no start");
            };
            element
                .attributes([(None, "id"), (Some(MAIN), "id"), (None, "state")])?
                .into_iter()
                .map(|found| Ok(element.value(found.as_ref())?.map(Cow::into_owned)))
                .collect()
        };
        let some = |text: &str| Some(text.to_owned());
        // In the order asked; of two prefixes of one namespace, the first.
        let xml = format!(
            r#"<a xmlns:m="{MAIN}" xmlns:n="{MAIN}" n:id="1 &amp; 2" m:id="3" m:state="x" id="4"/>"#
        );
        assert_eq!(read(&xml).unwrap(), [some("4"), some("1 & 2"), None]);
        assert_eq!(read("<a/>").unwrap(), [None, None, None]);

        // What is not well formed is Corrupt up to the last one found.
        let all = format!(r#"xmlns:m="{MAIN}" id="1" m:id="2" state="3""#);
        for broken in ["x:b=\"1\"", "c=\"1\" c=\"2\"", "c=1"] {
            let error = read(&format!("<a {broken} {all}/>")).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{broken}");
            assert_eq!(error.location().part(), Some("xl/workbook.xml"));
            assert_eq!(
                read(&format!("<a {all} {broken}/>")).unwrap(),
                [some("1"), some("2"), some("3")],
                "{broken}"
            );
        }
    }

    // XML 1.0 §2.11, §3.3.3, §4.6: line ends become `\n`, attribute values
    // turn white space into spaces, references and CDATA give their text.
    #[test]
    fn text_comes_resolved() {
        let xml = "<t a=\"x\r\ny\tz\">a\r\nb\rc &lt;&gt;&amp;&apos;&quot; &#65;&#x42; <![CDATA[<d>\r\n]]></t>";
        assert_eq!(
            events(xml).unwrap(),
            ["<other>", "\"a\nb\nc <>&'\" AB <d>\n\"", "</>"]
        );
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(xml.as_bytes(), "p.xml");
        let XmlEvent::Start(t) = reader.next(&mut budget).unwrap() else {
            panic!("no start");
        };
        assert_eq!(t.attribute(None, "a").unwrap().as_deref(), Some("x y z"));
    }

    fn corrupt(xml: &str) -> Error {
        let error = events(xml).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{xml}");
        assert_eq!(error.location().part(), Some("xl/workbook.xml"), "{xml}");
        error
    }

    // Spec §8: XML that is not well formed (XML 1.0 §2.1, §2.8, §4.1;
    // Namespaces in XML §5) or truncated is a broken file, at a byte of the
    // part.
    #[test]
    fn xml_that_is_not_well_formed_is_corrupt() {
        for xml in [
            "",
            "   ",
            "<a>",
            "<a><b></a>",
            "<a></b>",
            "<a b=\"1></a>",
            "<a>&nbsp;</a>",
            "<a>&#0;</a>",
            "<x:a/>",
            "<a/><b/>",
            "<a/>text",
        ] {
            corrupt(xml);
        }
        assert_eq!(corrupt("<a><b></a>").location().offset(), Some(6));
    }

    fn utf16(text: &str, bom: [u8; 2], unit: fn(u16) -> [u8; 2]) -> Vec<u8> {
        let mut bytes = bom.to_vec();
        for unit_ in text.encode_utf16() {
            bytes.extend(unit(unit_));
        }
        bytes
    }

    fn text_of(bytes: &[u8]) -> Result<String> {
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(bytes, "xl/workbook.xml");
        let mut text = String::new();
        loop {
            match reader.next(&mut budget)? {
                XmlEvent::Text(piece) => text.push_str(&piece),
                XmlEvent::Eof => return Ok(text),
                _ => {}
            }
        }
    }

    // ECMA-376 Part 2 §6.2.5 a): a part is UTF-8 or UTF-16, told by its byte
    // order mark (XML 1.0 §4.3.3, Appendix F).
    #[test]
    fn utf_16_and_utf_8_parts_read() {
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-16\"?><t>é€😀</t>";
        let little = utf16(xml, [0xFF, 0xFE], u16::to_le_bytes);
        assert_eq!(text_of(&little).unwrap(), "é€😀");
        let big = utf16(xml, [0xFE, 0xFF], u16::to_be_bytes);
        assert_eq!(text_of(&big).unwrap(), "é€😀");
        let xml = "\u{FEFF}<?xml version=\"1.0\" encoding=\"utf-8\"?><t>é</t>";
        assert_eq!(text_of(xml.as_bytes()).unwrap(), "é");
        assert_eq!(text_of("<t>é</t>".as_bytes()).unwrap(), "é");
    }

    // ECMA-376 Part 2 §6.2.5 a): UTF-16 also under the labels of its two
    // byte orders, with or without the byte order mark (XML 1.0 Appendix
    // F); PhpSpreadsheet `utf16be.xlsx` and `utf16be.bom.xlsx` (corpus).
    #[test]
    fn utf_16_reads_under_the_labels_of_its_byte_orders() {
        for (label, unit) in [
            ("UTF-16BE", u16::to_be_bytes as fn(u16) -> [u8; 2]),
            ("utf-16le", u16::to_le_bytes),
        ] {
            let xml = format!("<?xml version=\"1.0\" encoding=\"{label}\"?><t>é€😀</t>");
            let bom = unit(0xFEFF);
            assert_eq!(text_of(&utf16(&xml, bom, unit)).unwrap(), "é€😀", "{label}");
            let bare = &utf16(&xml, bom, unit)[2..];
            assert_eq!(text_of(bare).unwrap(), "é€😀", "{label} without BOM");
        }
    }

    // ECMA-376 Part 2 §6.2.5 a): another declared encoding, or bytes that are
    // not UTF-8, make a broken part.
    #[test]
    fn other_encodings_are_corrupt() {
        let xml = "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><t>x</t>";
        assert_eq!(
            text_of(xml.as_bytes()).unwrap_err().kind(),
            ErrorKind::Corrupt
        );
        let latin1 = b"<t>\xE9</t>";
        assert_eq!(text_of(latin1).unwrap_err().kind(), ErrorKind::Corrupt);
    }

    // Spec §9.1, ECMA-376 Part 2 §6.2.5: a DTD is ignored, and never
    // defines an entity.
    #[test]
    fn a_dtd_is_ignored() {
        let xml = "<?xml version=\"1.0\"?><!DOCTYPE a [<!ENTITY e \"boom\">]><a>x</a>";
        assert_eq!(events(xml).unwrap(), ["<other>", "\"x\"", "</>"]);
        corrupt("<!DOCTYPE a [<!ENTITY e \"boom\">]><a>&e;</a>");
    }

    // Spec §9.1: at most 256 nested elements.
    #[test]
    fn nesting_stops_at_256_levels() {
        let nested = |levels: usize| format!("{}{}", "<a>".repeat(levels), "</a>".repeat(levels));
        assert_eq!(events(&nested(MAX_DEPTH)).unwrap().len(), 2 * MAX_DEPTH);
        let error = corrupt(&nested(MAX_DEPTH + 1));
        assert!(error.to_string().contains("256"), "{error}");
    }

    // Spec §10.1: the bytes of one XML event count in the Memory Budget, and
    // an event larger than the room left gives MemoryBudgetExceeded.
    #[test]
    fn an_event_counts_in_the_memory_budget() {
        let text = "x".repeat(300_000);
        let xml = format!("<t>{text}</t>");
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(xml.as_bytes(), "xl/sharedStrings.xml");
        reader.next(&mut budget).unwrap();
        let XmlEvent::Text(piece) = reader.next(&mut budget).unwrap() else {
            panic!("no text");
        };
        assert_eq!(piece.len(), text.len());
        reader.next(&mut budget).unwrap();
        assert!(budget.used() >= text.len(), "{}", budget.used());
        reader.release(&mut budget);
        assert_eq!(budget.used(), 0);

        let mut budget = crate::memory::budget();
        budget.reserve(crate::MIN_MEMORY_BUDGET - 200_000).unwrap();
        let mut reader = XmlReader::new(xml.as_bytes(), "xl/sharedStrings.xml");
        reader.next(&mut budget).unwrap();
        let error = reader.next(&mut budget).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("xl/sharedStrings.xml"));
    }

    // Spec §10.1: the names of the open elements, which quick-xml keeps to
    // match the end tags, count in the Memory Budget until they close
    // (fuzz ods, #523 8.16: 5.5 MB of nested names of 31 KB).
    #[test]
    fn the_names_of_the_open_elements_count_in_the_memory_budget() {
        let name = "a".repeat(30_000);
        let xml = format!("<{name}><{name}/></{name}>");
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(xml.as_bytes(), "content.xml");
        reader.next(&mut budget).unwrap();
        reader.next(&mut budget).unwrap();
        let open = budget.used();
        reader.next(&mut budget).unwrap();
        reader.next(&mut budget).unwrap();
        assert!(
            open - budget.used() >= 4 * name.len(),
            "{open} {}",
            budget.used()
        );
        // A part left with open elements gives their names back.
        let mut reader = XmlReader::new(xml.as_bytes(), "content.xml");
        let before = budget.used();
        reader.next(&mut budget).unwrap();
        reader.release(&mut budget);
        assert_eq!(budget.used(), before);

        let nested = format!(
            "{}{}",
            format!("<{name}>").repeat(40),
            format!("</{name}>").repeat(40)
        );
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(nested.as_bytes(), "content.xml");
        let error = loop {
            match reader.next(&mut budget) {
                Ok(XmlEvent::Eof) => panic!("the names fit"),
                Ok(_) => {}
                Err(error) => break error,
            }
        };
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("content.xml"));
    }

    // Spec §10.1: the xmlns declarations of the open elements, which
    // quick-xml copies to resolve the prefixes, count like their names
    // (#523 8.17 R12).
    #[test]
    fn the_namespace_declarations_of_the_open_elements_count_in_the_memory_budget() {
        let uri = "u".repeat(30_000);
        let opening = |i: usize| format!("<a xmlns:p{i}=\"{uri}\" xmlns=\"{uri}\">");
        let open: String = (0..40).map(opening).collect();
        let xml = format!("{open}{}", "</a>".repeat(40));
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(xml.as_bytes(), "content.xml");
        let error = loop {
            match reader.next(&mut budget) {
                Ok(XmlEvent::Eof) => panic!("the declarations fit"),
                Ok(_) => {}
                Err(error) => break error,
            }
        };
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("content.xml"));
        reader.release(&mut budget);
        assert_eq!(budget.used(), 0);

        // An element gives back at its end what it took at its start.
        let siblings: String = (0..100).map(|i| opening(i) + "</a>").collect();
        let xml = format!("<r>{siblings}</r>");
        let mut reader = XmlReader::new(xml.as_bytes(), "content.xml");
        while !matches!(reader.next(&mut budget).unwrap(), XmlEvent::Eof) {}
        reader.release(&mut budget);
        assert_eq!(budget.used(), 0);
    }

    /// What comes in `<r xmlns:t="u"><b>{content}</b></r>` after `<b>`, with
    /// the plain children skipped or not: each event, or the error, with its
    /// place in the part. The source gives `chunk` bytes at a time.
    fn after_b(content: &str, skip: bool, chunk: usize) -> Vec<String> {
        // Looking for the XML declaration, `DecodingReader` reads 128 bytes and
        // gives them a tag at a time: the root tag takes all of them, so what
        // follows comes as the source gives it.
        let xml = format!("<r xmlns:t=\"u\"{:113}><b>{content}</b></r>", "");
        let source = io::BufReader::with_capacity(chunk, xml.as_bytes());
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(source, "content.xml");
        for _ in 0..2 {
            assert!(matches!(reader.next(&mut budget), Ok(XmlEvent::Start(_))));
        }
        if skip {
            reader.skip_plain_children().unwrap();
        }
        let mut out = Vec::new();
        loop {
            let event = match reader.next(&mut budget) {
                Ok(XmlEvent::Start(element)) => format!("<{}>", element.start.name().as_ref()),
                Ok(XmlEvent::End) => "</>".to_owned(),
                Ok(XmlEvent::Text(text)) => text.into_owned(),
                Ok(XmlEvent::Other) => "other".to_owned(),
                Ok(XmlEvent::Eof) => return out,
                Err(error) => {
                    out.push(format!("{error} {:?}", error.location()));
                    return out;
                }
            };
            out.push(format!("{event} {}", reader.xml.buffer_position()));
        }
    }

    // The plain children go, and what follows them reads as without the
    // skip, errors and their offsets included (#827 11.5h).
    #[test]
    fn plain_children_are_skipped() {
        // The events of each plain child.
        for (plain, events) in [
            ("<t:p/>", 2),
            ("<p/>", 2),
            ("<t:p></t:p>", 2),
            ("<t:p>1 > é</t:p>", 3),
        ] {
            for after in [
                "",
                " <t:p/>",
                "1<t:p/>",
                "<t:p a=\"1\"/>",
                "<t:p >1</t:p>",
                "<t:p>1</t:p >",
                "<t:p>1<t:s/></t:p>",
                "<t:p>&lt;</t:p>",
                "<t:p>&none;</t:p>",
                "<t:p><![CDATA[1]]></t:p>",
                "<t:p>1</t:q>",
                "<x:p/>",
                "<!--1-->",
                "<t:p",
            ] {
                let content = format!("{plain}{plain}{after}");
                let read = after_b(&content, false, 8192);
                assert_eq!(
                    after_b(&content, true, 8192),
                    read[2 * events..],
                    "{content}"
                );
                // A source that gives less may leave them to `next`.
                for chunk in [1, 7, 30] {
                    let skipped = after_b(&content, true, chunk);
                    assert!(read.ends_with(&skipped), "{content}: {skipped:?}");
                }
            }
        }
    }

    // After an empty element comes a sibling, not a child.
    #[test]
    fn the_siblings_of_an_empty_element_are_not_skipped() {
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(&b"<r><b/><c/></r>"[..], "content.xml");
        for _ in 0..2 {
            assert!(matches!(reader.next(&mut budget), Ok(XmlEvent::Start(_))));
        }
        reader.skip_plain_children().unwrap();
        assert!(matches!(reader.next(&mut budget), Ok(XmlEvent::End)));
        reader.skip_plain_children().unwrap();
        assert!(matches!(reader.next(&mut budget), Ok(XmlEvent::Start(_))));
    }

    // Spec §9.1: a plain child past the limit of open elements is an error
    // with the skip too.
    #[test]
    fn a_plain_child_past_the_depth_limit_is_not_skipped() {
        let xml = "<a>".repeat(MAX_DEPTH) + "<a/>";
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(xml.as_bytes(), "content.xml");
        for _ in 0..MAX_DEPTH {
            assert!(matches!(reader.next(&mut budget), Ok(XmlEvent::Start(_))));
        }
        reader.skip_plain_children().unwrap();
        assert!(reader.next(&mut budget).is_err());
    }

    /// The original text of each event of `bytes`, the empty ones left out,
    /// from a source that gives `chunk` bytes at a time.
    fn raw_events(bytes: &[u8], chunk: usize) -> Vec<String> {
        let mut budget = crate::memory::budget();
        let source = io::BufReader::with_capacity(chunk, bytes);
        let mut reader = XmlReader::keeping_raw(source, "content.xml").unwrap();
        let mut out = Vec::new();
        loop {
            let end = matches!(reader.next(&mut budget).unwrap(), XmlEvent::Eof);
            if !reader.raw().is_empty() {
                out.push(String::from_utf8(reader.raw().to_vec()).unwrap());
            }
            // It skips nothing that the original text would lose.
            reader.skip_plain_children().unwrap();
            if end {
                reader.release(&mut budget);
                assert_eq!(budget.used(), 0);
                return out;
            }
        }
    }

    // Spec §9.6: what is not touched stays as it is (#889 12.1b): comments,
    // processing instructions, unknown prefixes and attributes, the form of
    // the empty elements and of the tags, the line ends and the references.
    #[test]
    fn each_event_has_its_original_text() {
        let events = [
            "\u{FEFF}<?xml version='1.0' encoding=\"utf-8\"?>",
            "\r\n",
            "<!DOCTYPE r  >",
            "<?mso-application progid=\"x\" ?>",
            "<r xmlns:q='urn:q'  q:unknown=\"a&#10;b\" >",
            "<!-- <c/> -->",
            "a\r\nb",
            "&lt;",
            "&#x41;",
            "é",
            "<![CDATA[<d>]]>",
            "<q:e />",
            "<f\n>",
            "</f >",
            "</r>",
            "\n",
        ];
        let xml = events.concat();
        for chunk in [1, 2, 7, 8192] {
            let read = raw_events(xml.as_bytes(), chunk);
            assert_eq!(read.concat(), xml, "{chunk}");
            // A source that gives little may split the text.
            if chunk == 8192 {
                assert_eq!(read, events);
            }
        }
    }

    // Spec §9.6: a UTF-16 part comes out in UTF-8, and says so (#889 12.1b).
    #[test]
    fn the_original_text_of_a_utf_16_part_is_utf_8() {
        for (label, unit) in [
            ("UTF-16", u16::to_le_bytes as fn(u16) -> [u8; 2]),
            ("utf-16be", u16::to_be_bytes),
            ("UTF-16LE", u16::to_le_bytes),
        ] {
            let xml =
                format!("<?xml version=\"1.0\" encoding='{label}' standalone=\"yes\"?><t>é€😀</t>");
            let bytes = utf16(&xml, unit(0xFEFF), unit);
            // With and without the byte order mark.
            for bytes in [&bytes[..], &bytes[2..]] {
                assert_eq!(
                    raw_events(bytes, 8192).concat(),
                    "<?xml version=\"1.0\" encoding='UTF-8' standalone=\"yes\"?><t>é€😀</t>",
                    "{label}"
                );
            }
        }
        let bytes = utf16("<t>é</t>", [0xFF, 0xFE], u16::to_le_bytes);
        assert_eq!(raw_events(&bytes, 8192).concat(), "<t>é</t>");
    }

    // Spec §10.1: the copy of the original text counts too (#889 12.1b).
    #[test]
    fn the_original_text_counts_in_the_memory_budget() {
        let xml = format!("<t>{}</t>", "x".repeat(200_000));
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::keeping_raw(xml.as_bytes(), "content.xml").unwrap();
        reader.next(&mut budget).unwrap();
        reader.next(&mut budget).unwrap();
        assert!(budget.used() >= 400_000, "{} accounted", budget.used());

        // Room for the event, not for its two copies.
        let mut budget = crate::memory::budget();
        budget.reserve(crate::MIN_MEMORY_BUDGET - 600_000).unwrap();
        let mut reader = XmlReader::keeping_raw(xml.as_bytes(), "content.xml").unwrap();
        reader.next(&mut budget).unwrap();
        let error = reader.next(&mut budget).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    /// A source that gives `<t>` and then fails with `error`.
    struct Failing(Option<io::Error>);

    impl Read for Failing {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.take() {
                Some(error) if buf.len() < 1_000_000 => Err(error),
                _ => Ok(0),
            }
        }
    }

    // Spec §8: an error of the source keeps its kind: a broken ZIP entry
    // stays Corrupt, a failing disk is Io.
    #[test]
    fn errors_of_the_source_keep_their_kind() {
        let broken = Error::new(ErrorKind::Corrupt, "the ZIP entry is broken").into_io();
        for (error, kind) in [
            (broken, ErrorKind::Corrupt),
            (io::Error::other("the disk is gone"), ErrorKind::Io),
        ] {
            let source = io::BufReader::new(b"<t>".chain(Failing(Some(error))));
            let mut budget = crate::memory::budget();
            let mut reader = XmlReader::new(source, "xl/workbook.xml");
            let error = loop {
                match reader.next(&mut budget) {
                    Ok(XmlEvent::Eof) => panic!("no error"),
                    Ok(_) => {}
                    Err(error) => break error,
                }
            };
            assert_eq!(error.kind(), kind);
        }
    }

    // Spec §10.1: the buffer of an event counts as soon as the event is
    // read, while its receiver may reserve memory of its own.
    #[test]
    fn the_buffer_of_an_event_counts_as_soon_as_it_is_read() {
        let xml = format!("<t>{}</t>", "a".repeat(100_000));
        let mut budget = crate::memory::budget();
        let mut reader = XmlReader::new(xml.as_bytes(), "xl/workbook.xml");
        assert!(matches!(reader.next(&mut budget), Ok(XmlEvent::Start(_))));
        match reader.next(&mut budget) {
            Ok(XmlEvent::Text(text)) => assert_eq!(text.len(), 100_000),
            _ => panic!("no text"),
        }
        assert!(budget.used() >= 100_000, "{} accounted", budget.used());
        reader.release(&mut budget);
        assert_eq!(budget.used(), 0);
    }
}
