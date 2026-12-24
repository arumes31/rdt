//! TS XML v3.00 parser and serializer (quick-xml, no side effects).

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use quick_xml::XmlVersion;

use super::model::{TaskSequence, Variable};

#[derive(Debug)]
pub enum TsError {
    Xml(quick_xml::Error),
    Msg(String),
}

impl std::fmt::Display for TsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TsError::Xml(e) => write!(f, "xml: {e}"),
            TsError::Msg(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for TsError {}

impl From<quick_xml::Error> for TsError {
    fn from(e: quick_xml::Error) -> Self {
        TsError::Xml(e)
    }
}

/// Parse a task-sequence document from XML text.
pub fn parse(input: &str) -> Result<TaskSequence, TsError> {
    let mut reader = Reader::from_str(input);
    // Don't trim: entity refs split text into multiple events and per-event
    // trimming would eat the spaces around them. We trim each element's
    // accumulated text on push instead.
    reader.config_mut().trim_text(false);

    // Stack of open elements: (name, attrs, children).
    let mut stack: Vec<Open> = Vec::new();
    let mut root: Option<Node> = None;
    let mut text = String::new();

    loop {
        match reader.read_event()? {
            Event::Start(el) => {
                stack.push((el_name(&el)?, el_attrs(&el)?, Vec::new()));
                text.clear();
            }
            Event::Empty(el) => {
                let node = Node::Element(El {
                    name: el_name(&el)?,
                    attrs: el_attrs(&el)?,
                    children: Vec::new(),
                });
                attach(&mut stack, &mut root, node)?;
            }
            Event::End(_) => {
                let (name, attrs, mut children) = stack
                    .pop()
                    .ok_or_else(|| TsError::Msg("unexpected end element".into()))?;
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    children.push(Node::Text(trimmed.to_string()));
                }
                text.clear();
                attach(&mut stack, &mut root, Node::Element(El { name, attrs, children }))?;
            }
            Event::Text(t) => {
                text.push_str(&quick_xml::escape::unescape(t.as_ref()).map_err(|e| TsError::Msg(e.to_string()))?);
            }
            Event::CData(t) => {
                text.push_str(&t.into_inner());
            }
            Event::GeneralRef(r) => {
                if let Some(ch) = r.resolve_char_ref().map_err(|e| TsError::Msg(e.to_string()))? {
                    text.push(ch);
                } else {
                    let name = r.as_ref();
                    match quick_xml::escape::resolve_xml_entity(name) {
                        Some(decoded) => text.push_str(decoded),
                        // Unknown entity: keep it verbatim so re-serialization round-trips.
                        None => {
                            text.push('&');
                            text.push_str(name);
                            text.push(';');
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    let node = root.ok_or_else(|| TsError::Msg("empty document".into()))?;
    let Node::Element(el) = node else {
        return Err(TsError::Msg("document root is not an element".into()));
    };
    if el.name != "sequence" {
        return Err(TsError::Msg(format!(
            "root element is <{}>, expected <sequence>",
            el.name
        )));
    }

    let mut ts = TaskSequence {
        version: attr(&el.attrs, "version").unwrap_or("3.00").to_string(),
        name: attr(&el.attrs, "name").unwrap_or_default().to_string(),
        description: attr(&el.attrs, "description").unwrap_or_default().to_string(),
        global_vars: Vec::new(),
        nodes: Vec::new(),
    };

    for child in el.children {
        match child {
            Node::Element(c) if c.name == "globalVarList" => {
                ts.global_vars = parse_var_list(&c)?;
            }
            Node::Element(c) if c.name == "group" || c.name == "step" => {
                ts.nodes.push(parse_top_node(&c)?);
            }
            Node::Element(c) => {
                return Err(TsError::Msg(format!("unexpected <{}> inside <sequence>", c.name)));
            }
            Node::Text(_) => {}
        }
    }

    Ok(ts)
}

/// Intermediate parse tree; converted into the typed model by `parse_top_node`.
enum Node {
    Element(El),
    Text(String),
}

struct El {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Node>,
}

/// An open element: name, attributes, children.
type Open = (String, Vec<(String, String)>, Vec<Node>);

fn attach(stack: &mut [Open], root: &mut Option<Node>, node: Node) -> Result<(), TsError> {
    match stack.last_mut() {
        Some((_, _, kids)) => kids.push(node),
        None if root.is_some() => return Err(TsError::Msg("multiple root elements".into())),
        None => *root = Some(node),
    }
    Ok(())
}

fn el_name(el: &BytesStart<'_>) -> Result<String, TsError> {
    Ok(el.local_name().as_ref().to_string())
}

fn el_attrs(el: &BytesStart<'_>) -> Result<Vec<(String, String)>, TsError> {
    let mut out = Vec::new();
    for attr in el.attributes() {
        let attr = attr.map_err(|e| TsError::Msg(e.to_string()))?;
        out.push((
            attr.key.as_ref().to_string(),
            attr.normalized_value(XmlVersion::Explicit1_0)?.into_owned(),
        ));
    }
    Ok(out)
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn parse_var_list(el: &El) -> Result<Vec<Variable>, TsError> {
    let mut vars = Vec::new();
    for node in &el.children {
        if let Node::Element(v) = node {
            if v.name != "variable" {
                continue;
            }
            let value = v
                .children
                .iter()
                .find_map(|n| match n {
                    Node::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .unwrap_or_default();
            vars.push(Variable {
                name: attr(&v.attrs, "name").unwrap_or_default().to_string(),
                property: attr(&v.attrs, "property").unwrap_or_default().to_string(),
                value: value.to_string(),
            });
        }
    }
    Ok(vars)
}

fn parse_top_node(el: &El) -> Result<super::model::Node, TsError> {
    if el.name == "group" {
        Ok(super::model::Node::Group(parse_group(el)?))
    } else {
        Ok(super::model::Node::Step(parse_step(el)?))
    }
}

fn parse_group(el: &El) -> Result<super::model::Group, TsError> {
    let mut condition = None;
    let mut nodes = Vec::new();
    for node in &el.children {
        if let Node::Element(c) = node {
            match c.name.as_str() {
                "condition" => condition = Some(parse_condition(c)?),
                "group" | "step" => nodes.push(parse_top_node(c)?),
                // legacy emits an empty `<action />` placeholder at group level
                // (see Templates\Client.xml, group "Imaging"); it carries no data.
                "action" => {}
                other => return Err(TsError::Msg(format!("unexpected <{other}> inside <group>"))),
            }
        }
    }
    Ok(super::model::Group {
        name: attr(&el.attrs, "name").unwrap_or_default().to_string(),
        disable: flag(attr(&el.attrs, "disable")),
        continue_on_error: flag(attr(&el.attrs, "continueOnError")),
        description: attr(&el.attrs, "description").unwrap_or_default().to_string(),
        expand: flag(attr(&el.attrs, "expand")),
        condition,
        nodes,
    })
}

fn parse_step(el: &El) -> Result<super::model::Step, TsError> {
    // Read by the engine only. A typing error would leave the step without its repeats or limit, unnoticed.
    for (name, limit) in [
        ("retryCount", 20),
        ("retryPauseSeconds", 3600),
        ("timeLimitMinutes", 10080),
    ] {
        let value = attr(&el.attrs, name).unwrap_or_default().trim();
        if !value.is_empty() && !value.parse::<u32>().is_ok_and(|n| n <= limit) {
            return Err(TsError::Msg(format!(
                "{name} '{value}' is not a number from 0 to {limit}"
            )));
        }
    }
    let mut vars = Vec::new();
    let mut condition = None;
    let mut action = String::new();
    for node in &el.children {
        if let Node::Element(c) = node {
            match c.name.as_str() {
                "defaultVarList" => vars = parse_var_list(c)?,
                "condition" => condition = Some(parse_condition(c)?),
                "action" => {
                    action = c
                        .children
                        .iter()
                        .find_map(|n| match n {
                            Node::Text(t) => Some(t.as_str()),
                            _ => None,
                        })
                        .unwrap_or_default()
                        .to_string();
                }
                other => return Err(TsError::Msg(format!("unexpected <{other}> inside <step>"))),
            }
        }
    }
    Ok(super::model::Step {
        step_type: attr(&el.attrs, "type").map(str::to_string),
        name: attr(&el.attrs, "name").unwrap_or_default().to_string(),
        disable: flag(attr(&el.attrs, "disable")),
        continue_on_error: flag(attr(&el.attrs, "continueOnError")),
        success_code_list: attr(&el.attrs, "successCodeList")
            .unwrap_or_default()
            .split_whitespace()
            .map(|s| {
                s.parse::<i32>()
                    .map_err(|_| TsError::Msg(format!("invalid successCodeList entry '{s}'")))
            })
            .collect::<Result<Vec<_>, _>>()?,
        description: attr(&el.attrs, "description").unwrap_or_default().to_string(),
        start_in: attr(&el.attrs, "startIn").map(str::to_string),
        run_in: attr(&el.attrs, "runIn").map(str::to_string),
        condition,
        default_vars: vars,
        action,
    })
}

fn parse_condition(el: &El) -> Result<super::model::Condition, TsError> {
    let mut items = Vec::new();
    for node in &el.children {
        if let Node::Element(c) = node {
            items.push(parse_cond_item(c)?);
        }
    }
    Ok(super::model::Condition { items })
}

/// Everything about an item this model has no fields for.
fn other_item(el: &El) -> super::model::OtherItem {
    let mut item = super::model::OtherItem {
        name: el.name.clone(),
        attrs: el.attrs.clone(),
        children: Vec::new(),
        text: String::new(),
    };
    for node in &el.children {
        match node {
            Node::Element(child) => item.children.push(other_item(child)),
            Node::Text(text) => item.text.push_str(text),
        }
    }
    item
}

/// A variable expression as the Workbench writes it: these three elements and nothing else.
fn variable_expression(el: &El) -> Option<super::model::VarExpr> {
    let [(name, value)] = &el.attrs[..] else { return None };
    if name != "type" || value != "SMS_TaskSequence_VariableConditionExpression" {
        return None;
    }
    let mut found = super::model::VarExpr {
        variable: String::new(),
        operator: String::new(),
        value: String::new(),
    };
    for node in &el.children {
        let Node::Element(v) = node else { continue };
        let field = match attr(&v.attrs, "name").filter(|_| v.name == "variable" && v.attrs.len() == 1)? {
            "Variable" => &mut found.variable,
            "Operator" => &mut found.operator,
            "Value" => &mut found.value,
            _ => return None,
        };
        *field = other_item(v).text;
    }
    Some(found)
}

fn parse_cond_item(el: &El) -> Result<super::model::CondItem, TsError> {
    use super::model::CondItem;
    match el.name.as_str() {
        "operator" => {
            let op = attr(&el.attrs, "type").unwrap_or("and").to_ascii_lowercase();
            if op == "not" {
                return Ok(CondItem::Other(other_item(el)));
            }
            let mut children = Vec::new();
            for node in &el.children {
                if let Node::Element(c) = node {
                    children.push(parse_cond_item(c)?);
                }
            }
            match op.as_str() {
                "or" => Ok(CondItem::Or(children)),
                "and" => Ok(CondItem::And(children)),
                other => Err(TsError::Msg(format!("unsupported condition operator '{other}'"))),
            }
        }
        "expression" => Ok(variable_expression(el).map_or_else(|| CondItem::Other(other_item(el)), CondItem::Expr)),
        // Short forms the engine takes too.
        "or" | "and" => Ok(CondItem::Other(other_item(el))),
        other => Err(TsError::Msg(format!("unexpected <{other}> inside <condition>"))),
    }
}

fn flag(v: Option<&str>) -> bool {
    v.is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

/// Serialize a task sequence back to TS XML v3.00 text.
pub fn write(ts: &super::model::TaskSequence) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\"?>\n");
    out.push_str(&format!(
        "<sequence version=\"{}\" name=\"{}\" description=\"{}\">\n",
        esc_attr(&ts.version),
        esc_attr(&ts.name),
        esc_attr(&ts.description)
    ));
    if !ts.global_vars.is_empty() {
        out.push_str("  <globalVarList>\n");
        for v in &ts.global_vars {
            out.push_str(&format!(
                "    <variable name=\"{}\" property=\"{}\">{}</variable>\n",
                esc_attr(&v.name),
                esc_attr(&v.property),
                esc(&v.value)
            ));
        }
        out.push_str("  </globalVarList>\n");
    }
    for node in &ts.nodes {
        write_node(node, 1, &mut out);
    }
    out.push_str("</sequence>\n");
    out
}

fn write_node(node: &super::model::Node, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    match node {
        super::model::Node::Group(g) => {
            out.push_str(&format!(
                "{pad}<group name=\"{}\" disable=\"{}\" continueOnError=\"{}\" description=\"{}\" expand=\"{}\">\n",
                esc_attr(&g.name),
                b2s(g.disable),
                b2s(g.continue_on_error),
                esc_attr(&g.description),
                b2s(g.expand)
            ));
            if let Some(c) = &g.condition {
                write_condition(c, depth + 1, out);
            }
            for n in &g.nodes {
                write_node(n, depth + 1, out);
            }
            out.push_str(&format!("{pad}</group>\n"));
        }
        super::model::Node::Step(s) => {
            out.push_str(&format!(
                "{pad}<step{} name=\"{}\" disable=\"{}\" continueOnError=\"{}\" successCodeList=\"{}\" description=\"{}\"{}\n",
                s.step_type.as_ref().map(|t| format!(" type=\"{}\"", esc_attr(t))).unwrap_or_default(),
                esc_attr(&s.name),
                b2s(s.disable),
                b2s(s.continue_on_error),
                s.success_code_list.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(" "),
                esc_attr(&s.description),
                s.start_in.as_ref().map(|v| format!(" startIn=\"{}\"", esc_attr(v))).unwrap_or_default(),
            ));
            if let Some(r) = &s.run_in {
                out.push_str(&format!("{}runIn=\"{}\"\n", pad, esc_attr(r)));
            }
            out.push('>');
            out.push('\n');
            if let Some(c) = &s.condition {
                write_condition(c, depth + 1, out);
            }
            if !s.default_vars.is_empty() {
                out.push_str(&format!("{pad}  <defaultVarList>\n"));
                for v in &s.default_vars {
                    out.push_str(&format!(
                        "{pad}    <variable name=\"{}\" property=\"{}\">{}</variable>\n",
                        esc_attr(&v.name),
                        esc_attr(&v.property),
                        esc(&v.value)
                    ));
                }
                out.push_str(&format!("{pad}  </defaultVarList>\n"));
            }
            out.push_str(&format!("{pad}  <action>{}</action>\n", esc(&s.action)));
            out.push_str(&format!("{pad}</step>\n"));
        }
    }
}

fn write_condition(c: &super::model::Condition, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    out.push_str(&format!("{pad}<condition>\n"));
    for item in &c.items {
        write_cond_item(item, depth + 1, out);
    }
    out.push_str(&format!("{pad}</condition>\n"));
}

fn write_cond_item(item: &super::model::CondItem, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    match item {
        super::model::CondItem::Or(children) | super::model::CondItem::And(children) => {
            let op = if matches!(item, super::model::CondItem::Or(_)) {
                "or"
            } else {
                "and"
            };
            out.push_str(&format!("{pad}<operator type=\"{op}\">\n"));
            for c in children {
                write_cond_item(c, depth + 1, out);
            }
            out.push_str(&format!("{pad}</operator>\n"));
        }
        super::model::CondItem::Expr(e) => {
            out.push_str(&format!(
                "{pad}<expression type=\"SMS_TaskSequence_VariableConditionExpression\">\n"
            ));
            out.push_str(&format!(
                "{pad}  <variable name=\"Variable\">{}</variable>\n",
                esc(&e.variable)
            ));
            out.push_str(&format!(
                "{pad}  <variable name=\"Operator\">{}</variable>\n",
                esc(&e.operator)
            ));
            out.push_str(&format!(
                "{pad}  <variable name=\"Value\">{}</variable>\n",
                esc(&e.value)
            ));
            out.push_str(&format!("{pad}</expression>\n"));
        }
        super::model::CondItem::Other(other) => write_other(other, depth, out),
    }
}

fn write_other(item: &super::model::OtherItem, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    out.push_str(&format!("{pad}<{}", item.name));
    for (k, v) in &item.attrs {
        out.push_str(&format!(" {k}=\"{}\"", esc_attr(v)));
    }
    if item.children.is_empty() && item.text.is_empty() && item.name != "variable" {
        out.push_str(" />\n");
        return;
    }
    out.push('>');
    out.push_str(&esc(&item.text));
    if !item.children.is_empty() {
        out.push('\n');
        for child in &item.children {
            write_other(child, depth + 1, out);
        }
        out.push_str(&pad);
    }
    out.push_str(&format!("</{}>\n", item.name));
}

fn b2s(b: bool) -> &'static str {
    if b {
        "true"
    } else {
        "false"
    }
}

/// Escape XML text content: only `&`, `<`, `>` are required. A literal `"`
/// is legal in text and is what the own task sequences use.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

/// Escape an XML attribute value (adds `"`).
fn esc_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#9;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0"?>
<sequence version="3.00" name="Test TS" description="d">
  <globalVarList>
    <variable name="OSGUID" property="OSGUID">{abc}</variable>
    <variable name="Empty" property="Empty"></variable>
  </globalVarList>
  <group name="Initialization" disable="false" continueOnError="false" description="" expand="false">
    <condition>
      <expression type="SMS_TaskSequence_VariableConditionExpression">
        <variable name="Variable">PHASE</variable>
        <variable name="Operator">equals</variable>
        <variable name="Value">VALIDATION</variable>
      </expression>
    </condition>
    <step type="BDD_Gather" name="Gather" disable="false" continueOnError="false" successCodeList="0 3010" description="" startIn="">
      <defaultVarList>
        <variable name="TestScope" property="TestScope">room</variable>
      </defaultVarList>
      <action>cscript.exe "%SCRIPTROOT%\ZTIGather.wsf"</action>
    </step>
  </group>
</sequence>
"#;

    #[test]
    fn parse_roundtrips() {
        let ts = parse(SAMPLE).unwrap();
        assert_eq!(ts.name, "Test TS");
        assert_eq!(ts.version, "3.00");
        assert_eq!(ts.global_vars.len(), 2);
        assert_eq!(ts.global_vars[1].value, "");
        assert_eq!(ts.nodes.len(), 1);

        let out = write(&ts);
        let ts2 = parse(&out).unwrap();
        assert_eq!(ts, ts2, "model must survive a write/parse cycle");
    }

    #[test]
    fn write_is_stable() {
        let ts = parse(SAMPLE).unwrap();
        let a = write(&ts);
        let b = write(&parse(&a).unwrap());
        assert_eq!(a, b, "serialization must be a fixed point");
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse("not xml at all").is_err());
        assert!(parse("<other/>").is_err());
        assert!(parse("<sequence/><sequence/>").is_err());
        assert!(parse(r#"<sequence><step name="S" successCodeList="0,3010"/></sequence>"#).is_err());
        assert!(parse(r#"<sequence><step name="S" retryCount="many"/></sequence>"#).is_err());
        assert!(parse(r#"<sequence><step name="S" retryCount="2" timeLimitMinutes="30"/></sequence>"#).is_ok());
        assert!(parse(r#"<sequence><group><condition><operator type="xor"/></condition></group></sequence>"#).is_err());
        assert!(parse(r#"<sequence><group><condition><expresion/></condition></group></sequence>"#).is_err());
    }

    #[test]
    fn roundtrips_char_refs_multiline_attrs_and_registry_conditions() {
        let xml = r#"<sequence version="3.00" name="A" description="line1&#10;line2&#9;end">
  <group name="G" disable="false" continueOnError="false" description="" expand="false">
    <condition>
      <expression type="SMS_TaskSequence_RegistryConditionExpression">
        <variable name="KeyPath">HKLM\SOFTWARE\Test</variable>
        <variable name="Operator">equals</variable>
        <variable name="Data">ok</variable>
      </expression>
    </condition>
    <step name="S" disable="false" continueOnError="false" successCodeList="0" description=""><action>a&#10;b</action></step>
  </group>
</sequence>"#;
        let ts = parse(xml).unwrap();
        assert_eq!(ts.description, "line1\nline2\tend");
        let saved = write(&ts);
        assert!(saved.contains("&#10;") && saved.contains("&#9;"));
        assert_eq!(parse(&saved).unwrap(), ts);
    }

    #[test]
    fn conditions_the_model_does_not_know_survive() {
        let condition = r#"    <condition>
      <expression type="SMS_TaskSequence_WMIConditionExpression">
        <variable name="Namespace">root\cimv2</variable>
        <variable name="Query">SELECT * FROM Win32_ComputerSystem WHERE Model LIKE "%X1%" AND TotalPhysicalMemory &gt; 1</variable>
      </expression>
      <operator type="not">
        <expression type="SMS_TaskSequence_FolderConditionExpression">
          <variable name="Path">C:\Old</variable>
          <variable name="DateTime"></variable>
        </expression>
        <expression variable="Make" operator="equals" value="A &amp; B" />
      </operator>
    </condition>
"#;
        let xml = format!(
            "<sequence><group name=\"G\">\n{condition}<step name=\"S\"><action>x</action></step></group></sequence>"
        );
        let ts = parse(&xml).unwrap();
        let saved = write(&ts);
        assert!(saved.contains(condition), "{saved}");
        assert_eq!(parse(&saved).unwrap(), ts);
    }
}
