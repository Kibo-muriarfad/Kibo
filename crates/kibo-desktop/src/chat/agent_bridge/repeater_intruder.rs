//! Repeater, Intruder, Sequencer, SourceMap, Comparer, and JWT tool helpers.

use super::*;

pub(super) fn apply_repeater_edit(
    raw: &str,
    op: &str,
    key: Option<&str>,
    value: Option<&str>,
    old: Option<&str>,
    full_raw: Option<&str>,
) -> Result<(String, bool, usize), String> {
    if op == "set_raw" {
        let next = full_raw.ok_or("Missing raw request for op=set_raw.")?;
        let (_, body) = split_http_head_body(next);
        return Ok((next.to_owned(), next != raw, body.len()));
    }
    if op == "replace_text" {
        let needle = old.filter(|s| !s.is_empty()).ok_or("Missing old text for op=replace_text.")?;
        let replacement = value.ok_or("Missing value for op=replace_text.")?;
        if !raw.contains(needle) {
            return Err("Text specified in `old` was not found in request.".to_owned());
        }
        let next = raw.replace(needle, replacement);
        let updated = refresh_content_length(&next, false);
        let final_len = split_http_head_body(&updated).1.len();
        let changed = updated != raw;
        return Ok((updated, changed, final_len));
    }

    let eol = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let (head, body) = split_http_head_body(raw);
    let mut lines: Vec<String> = head
        .split(eol)
        .map(str::to_owned)
        .collect();
    if lines.is_empty() {
        return Err("Empty HTTP request.".to_owned());
    }
    let sep = if head.is_empty() { "" } else { eol };
    let blank = if body.is_empty() && !raw.contains("\r\n\r\n") && !raw.contains("\n\n") {
        ""
    } else {
        eol
    };

    let (new_head, new_body, force_cl) = match op {
        "set_header" => {
            let hkey = key.map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing key for set_header.")?;
            let hval = value.ok_or("Missing value for set_header.")?;
            if hkey.contains(['\r', '\n', ':']) || hval.contains(['\r', '\n']) {
                return Err("Header name/value must not contain CR/LF (or ':' in name).".to_owned());
            }
            let prefix = format!("{}:", hkey.to_ascii_lowercase());
            let new_line = format!("{hkey}: {hval}");
            if let Some(pos) = lines
                .iter()
                .skip(1)
                .position(|l| l.to_ascii_lowercase().starts_with(&prefix))
            {
                lines[pos + 1] = new_line;
            } else {
                lines.push(new_line);
            }
            (lines.join(eol), body.to_owned(), false)
        }
        "remove_header" => {
            let hkey = key.map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing key for remove_header.")?;
            let prefix = format!("{}:", hkey.to_ascii_lowercase());
            let first = lines.remove(0);
            lines.retain(|l| !l.to_ascii_lowercase().starts_with(&prefix));
            lines.insert(0, first);
            (lines.join(eol), body.to_owned(), false)
        }
        "set_query" => {
            let qkey = key.map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing key for set_query.")?;
            let qval = value.ok_or("Missing value for set_query.")?;
            let parts: Vec<&str> = lines[0].splitn(3, ' ').collect();
            if parts.len() < 2 {
                return Err("Malformed HTTP request line.".to_owned());
            }
            let target = parts[1];
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            let mut pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            if let Some(existing) = pairs.iter_mut().find(|(k, _)| k == qkey) {
                existing.1 = qval.to_owned();
            } else {
                pairs.push((qkey.to_owned(), qval.to_owned()));
            }
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in pairs {
                ser.append_pair(&k, &v);
            }
            let new_target = format!("{path}?{}", ser.finish());
            lines[0] = if parts.len() == 3 {
                format!("{} {} {}", parts[0], new_target, parts[2])
            } else {
                format!("{} {}", parts[0], new_target)
            };
            (lines.join(eol), body.to_owned(), false)
        }
        "set_body_field" => {
            let fkey = key.map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing key for set_body_field.")?;
            let fval = value.ok_or("Missing value for set_body_field.")?;
            let trimmed_body = body.trim();
            let updated_body = if trimmed_body.starts_with('{') || trimmed_body.starts_with('[') {
                let mut doc: Value = serde_json::from_str(trimmed_body)
                    .map_err(|e| format!("Invalid JSON body: {e}"))?;
                let parsed_val: Value =
                    serde_json::from_str(fval).unwrap_or_else(|_| Value::String(fval.to_owned()));
                set_json_dot_path(&mut doc, fkey, parsed_val)?;
                serde_json::to_string(&doc).map_err(|e| e.to_string())?
            } else {
                let mut pairs: Vec<(String, String)> = url::form_urlencoded::parse(body.as_bytes())
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                if let Some(existing) = pairs.iter_mut().find(|(k, _)| k == fkey) {
                    existing.1 = fval.to_owned();
                } else {
                    pairs.push((fkey.to_owned(), fval.to_owned()));
                }
                let mut ser = url::form_urlencoded::Serializer::new(String::new());
                for (k, v) in pairs {
                    ser.append_pair(&k, &v);
                }
                ser.finish()
            };
            (lines.join(eol), updated_body, true)
        }
        other => return Err(format!("Unsupported edit_repeater_request op: {other}")),
    };

    let combined = format!("{new_head}{sep}{blank}{new_body}");
    let finalized = refresh_content_length(&combined, force_cl);
    let final_len = split_http_head_body(&finalized).1.len();
    let changed = finalized != raw;
    Ok((finalized, changed, final_len))
}

pub(super) fn split_http_head_body(raw: &str) -> (&str, &str) {
    if let Some((h, b)) = raw.split_once("\r\n\r\n") {
        (h, b)
    } else if let Some((h, b)) = raw.split_once("\n\n") {
        (h, b)
    } else {
        (raw, "")
    }
}

pub(super) fn refresh_content_length(raw: &str, force_add: bool) -> String {
    let eol = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let (head, body) = split_http_head_body(raw);
    let sep = if raw.contains("\r\n\r\n") {
        "\r\n\r\n"
    } else if raw.contains("\n\n") {
        "\n\n"
    } else {
        return raw.to_owned();
    };
    let mut lines: Vec<String> = head.split(eol).map(str::to_owned).collect();
    let new_cl = format!("Content-Length: {}", body.len());
    if let Some(pos) = lines
        .iter()
        .skip(1)
        .position(|l| l.to_ascii_lowercase().starts_with("content-length:"))
    {
        lines[pos + 1] = new_cl;
    } else if force_add || !body.is_empty() {
        lines.push(new_cl);
    }
    format!("{}{sep}{body}", lines.join(eol))
}

pub(super) fn set_json_dot_path(doc: &mut Value, path: &str, new_val: Value) -> Result<(), String> {
    let segments: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return Err("Empty JSON key path.".to_owned());
    }
    let mut cur = doc;
    for (i, seg) in segments.iter().enumerate() {
        let is_last = i + 1 == segments.len();
        if let Value::Array(arr) = cur {
            let idx = seg
                .parse::<usize>()
                .map_err(|_| format!("Invalid array index '{seg}' in path '{path}'."))?;
            let slot = arr
                .get_mut(idx)
                .ok_or_else(|| format!("Array index {idx} out of range in path '{path}'."))?;
            if is_last {
                *slot = new_val;
                return Ok(());
            }
            cur = slot;
        } else if let Value::Object(map) = cur {
            if is_last {
                map.insert((*seg).to_owned(), new_val);
                return Ok(());
            }
            cur = map
                .entry((*seg).to_owned())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
        } else {
            return Err(format!("Cannot traverse '{seg}' inside non-container JSON value."));
        }
    }
    Ok(())
}

pub(super) fn intruder_attack_type_label(kind: AttackType) -> &'static str {
    match kind {
        AttackType::Sniper => "sniper",
        AttackType::BatteringRam => "battering_ram",
        AttackType::Pitchfork => "pitchfork",
        AttackType::ClusterBomb => "cluster_bomb",
    }
}

pub(super) fn validate_intruder_set_count(
    attack_type: AttackType,
    positions: usize,
    provided_sets: usize,
) -> Result<(), String> {
    match attack_type {
        AttackType::Pitchfork | AttackType::ClusterBomb => {
            if provided_sets < positions {
                return Err(format!(
                    "attack_type '{}' requires {positions} payload sets for {positions} positions (got {provided_sets}).",
                    intruder_attack_type_label(attack_type)
                ));
            }
        }
        AttackType::Sniper | AttackType::BatteringRam => {
            if provided_sets == 0 {
                return Err(format!(
                    "attack_type '{}' requires at least 1 payload set.",
                    intruder_attack_type_label(attack_type)
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn intruder_estimate_summary(
    tab: &kibo::intruder::intruder_tool::AttackTab,
) -> (Vec<usize>, bool, u64, bool, Vec<String>) {
    let positions = tab.positions.position_count();
    let attack_type = tab.positions.attack_type;
    let active_sets = attack_type.set_count(positions);
    let mut set_counts = Vec::with_capacity(active_sets);
    let mut capped = false;
    let mut warnings = Vec::new();
    let gen_cap = kibo::intruder::payload_generator::CAP;
    for i in 0..active_sets {
        let count = tab
            .payloads
            .sets
            .get(i)
            .and_then(|s| s.count())
            .unwrap_or(0);
        if count >= gen_cap {
            capped = true;
            warnings.push(format!("Payload set #{} reached generator CAP ({gen_cap}).", i + 1));
        }
        set_counts.push(count);
    }
    match attack_type {
        AttackType::Pitchfork if set_counts.len() >= 2 => {
            let min = set_counts.iter().copied().min().unwrap_or(0);
            let max = set_counts.iter().copied().max().unwrap_or(0);
            if min != max {
                warnings.push(format!(
                    "pitchfork truncates to the shortest payload set length ({min} of {max})."
                ));
            }
        }
        AttackType::ClusterBomb => {
            for (i, &c) in set_counts.iter().enumerate() {
                if c == 0 {
                    warnings.push(format!(
                        "estimated_requests = 0 because payload set #{} is empty.",
                        i + 1
                    ));
                }
            }
        }
        _ => {}
    }
    let combo_est = attack_type.request_count(positions, &set_counts);
    let max_req = kibo::intruder::attack_engine::MAX_REQUESTS as u64;
    let capped_combo = if combo_est > max_req {
        capped = true;
        warnings.push(format!(
            "Total combinations exceed MAX_REQUESTS ({max_req}); execution will cap at {max_req}."
        ));
        max_req
    } else {
        combo_est
    };
    let baseline = tab.options.baseline_request;
    let total = capped_combo.saturating_add(u64::from(baseline));
    (set_counts, baseline, total, capped, warnings)
}

pub(super) fn apply_intruder_payload_set(
    set: &mut kibo::intruder::payload_set::PayloadSet,
    spec: &Value,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    if let Some(arr) = spec.as_array() {
        set.selected = 0;
        set.simple.items = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        return Ok(());
    }
    let obj = spec
        .as_object()
        .ok_or("Each payload_sets entry must be an object or array of strings.")?;
    let ty = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("simple")
        .trim();
    match ty {
        "simple" => {
            let items = obj
                .get("items")
                .and_then(Value::as_array)
                .ok_or("payload set type 'simple' requires 'items' array.")?
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            set.selected = 0;
            set.simple.items = items;
        }
        "runtime_file" => {
            const MAX_RUNTIME_FILE_BYTES: u64 = 16 * 1024 * 1024;
            let path_str = obj
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains('\0'))
                .ok_or("payload set type 'runtime_file' requires valid 'path'.")?;
            let raw_path = std::path::PathBuf::from(path_str);
            let kibo_root = kibo::agents::tools::agent_terminal_cwd()
                .map_err(|e| format!("runtime_file root unavailable: {e}"))?;
            if !kibo::agents::runtime::is_path_within_workspace(&raw_path, &kibo_root) {
                return Err(format!(
                    "runtime_file '{path_str}' must stay inside ~/.kibo/."
                ));
            }
            let resolved = if raw_path.is_absolute() {
                raw_path
            } else {
                kibo_root.join(raw_path)
            };
            let sym_meta = std::fs::symlink_metadata(&resolved)
                .map_err(|e| format!("runtime_file '{path_str}' unreadable: {e}"))?;
            if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
                return Err(format!(
                    "runtime_file '{path_str}' must be a regular non-symlink file."
                ));
            }
            if sym_meta.len() > MAX_RUNTIME_FILE_BYTES {
                return Err(format!(
                    "runtime_file '{path_str}' exceeds 16 MiB limit ({} bytes).",
                    sym_meta.len()
                ));
            }
            let file = std::fs::File::open(&resolved)
                .map_err(|e| format!("runtime_file '{path_str}' read failed: {e}"))?;
            let reader = std::io::BufReader::new(file);
            let mut lines = 0usize;
            for line in std::io::BufRead::lines(reader) {
                line.map_err(|e| format!("runtime_file '{path_str}' read failed: {e}"))?;
                lines = lines.saturating_add(1);
            }
            set.selected = 1;
            set.runtime_file.path = Some(resolved);
            set.runtime_file.line_count = Some(lines);
            set.runtime_file.status = format!("Loaded {lines} lines");
        }
        "numbers" => {
            set.selected = 2;
            if let Some(v) = obj.get("from").and_then(json_scalar_string) {
                set.numbers.from_text = v;
            }
            if let Some(v) = obj.get("to").and_then(json_scalar_string) {
                set.numbers.to_text = v;
            }
            if let Some(v) = obj.get("step").and_then(json_scalar_string) {
                set.numbers.step_text = v;
            }
            if let Some(v) = obj.get("random").and_then(Value::as_bool) {
                set.numbers.random = v;
            }
            if let Some(v) = obj.get("hex").and_then(Value::as_bool) {
                set.numbers.hex = v;
            }
        }
        "dates" => {
            use kibo::intruder::dates_generator::DateStepUnit;
            set.selected = 3;
            if let Some(v) = obj.get("from").and_then(Value::as_str) {
                set.dates.from = v.to_owned();
            }
            if let Some(v) = obj.get("to").and_then(Value::as_str) {
                set.dates.to = v.to_owned();
            }
            if let Some(v) = obj.get("step").and_then(json_scalar_string) {
                set.dates.step_text = v;
            }
            if let Some(v) = obj.get("pattern").and_then(Value::as_str) {
                set.dates.pattern = v.to_owned();
            }
            if let Some(u) = obj.get("unit").and_then(Value::as_str) {
                set.dates.unit = match u.to_ascii_lowercase().as_str() {
                    "weeks" | "week" => DateStepUnit::Weeks,
                    "months" | "month" => DateStepUnit::Months,
                    "years" | "year" => DateStepUnit::Years,
                    "days" | "day" => DateStepUnit::Days,
                    other => return Err(format!("Unsupported dates unit: {other}")),
                };
            }
        }
        "brute_forcer" => {
            set.selected = 4;
            if let Some(cs) = obj.get("charset").and_then(Value::as_str) {
                if cs.is_empty() {
                    return Err("brute_forcer charset must not be empty.".to_owned());
                }
                set.brute_forcer.charset = cs.to_owned();
            }
            if let Some(v) = obj.get("min_len").and_then(json_scalar_string) {
                set.brute_forcer.min_len_text = v;
            }
            if let Some(v) = obj.get("max_len").and_then(json_scalar_string) {
                set.brute_forcer.max_len_text = v;
            }
        }
        "custom_iterator" => {
            set.selected = 8;
            set.custom_iterator.items = std::array::from_fn(|_| String::new());
            set.custom_iterator.separators = std::array::from_fn(|_| String::new());
            let items = obj
                .get("items")
                .and_then(Value::as_array)
                .ok_or("custom_iterator requires 'items' array of string arrays.")?;
            if items.len() > kibo::intruder::custom_iterator_generator::POSITIONS {
                warnings.push(format!(
                    "custom_iterator supports at most {} positions; extras ignored.",
                    kibo::intruder::custom_iterator_generator::POSITIONS
                ));
            }
            for (pi, slot) in items
                .iter()
                .take(kibo::intruder::custom_iterator_generator::POSITIONS)
                .enumerate()
            {
                let lines: Vec<String> = slot
                    .as_array()
                    .ok_or_else(|| format!("custom_iterator.items[{pi}] must be an array."))?
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                set.custom_iterator.items[pi] = lines.join("\n");
            }
            if let Some(seps) = obj.get("separators").and_then(Value::as_array) {
                for (pi, sep) in seps
                    .iter()
                    .take(kibo::intruder::custom_iterator_generator::POSITIONS)
                    .enumerate()
                {
                    if let Some(s) = sep.as_str() {
                        set.custom_iterator.separators[pi] = s.to_owned();
                    }
                }
            }
        }
        other => {
            return Err(format!(
                "Unsupported payload set type '{other}' (use simple|runtime_file|numbers|dates|brute_forcer|custom_iterator)."
            ));
        }
    }

    if let Some(proc_obj) = obj.get("processor").and_then(Value::as_object) {
        apply_intruder_processor(&mut set.processor, proc_obj)?;
    }
    Ok(())
}

pub(super) fn json_scalar_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(super) fn apply_intruder_processor(
    proc: &mut kibo::intruder::payload_processor::PayloadProcessor,
    obj: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    use kibo::intruder::payload_processor::{ProcessingRule, RuleKind};
    if let Some(en) = obj.get("encode_enabled").and_then(Value::as_bool) {
        proc.encode_enabled = en;
    }
    if let Some(chars) = obj.get("url_chars").and_then(Value::as_str) {
        proc.url_chars = chars.to_owned();
    }
    if let Some(rules) = obj.get("rules").and_then(Value::as_array) {
        let mut parsed = Vec::with_capacity(rules.len());
        for rv in rules {
            let ro = rv
                .as_object()
                .ok_or("Each processor rule must be an object.")?;
            let kind_str = ro
                .get("kind")
                .and_then(Value::as_str)
                .ok_or("Processor rule missing 'kind'.")?;
            let kind = match kind_str {
                "prefix" => RuleKind::Prefix,
                "suffix" => RuleKind::Suffix,
                "match_replace" => RuleKind::MatchReplace,
                "substring" => RuleKind::Substring,
                "reverse_substring" => RuleKind::ReverseSubstring,
                "case" => RuleKind::Case,
                "encode" => RuleKind::Encode,
                "decode" => RuleKind::Decode,
                "hash" => RuleKind::Hash,
                "raw" => RuleKind::Raw,
                "skip" => RuleKind::Skip,
                "base" => RuleKind::Base,
                "collaborator" => RuleKind::Collaborator,
                other => return Err(format!("Unsupported processor rule kind: {other}")),
            };
            let mut rule = ProcessingRule::new(kind);
            if let Some(en) = ro.get("enabled").and_then(Value::as_bool) {
                rule.enabled = en;
            }
            if let Some(a) = ro.get("a").and_then(Value::as_str) {
                rule.a = a.to_owned();
            }
            if let Some(b) = ro.get("b").and_then(Value::as_str) {
                rule.b = b.to_owned();
            }
            if let Some(f) = ro.get("from").and_then(Value::as_u64) {
                rule.from = f as usize;
            }
            if let Some(l) = ro.get("length").and_then(Value::as_u64) {
                rule.length = l as usize;
            }
            if let Some(loc) = ro.get("location").and_then(Value::as_bool) {
                rule.location = loc;
            }
            parsed.push(rule);
        }
        proc.rules = parsed;
    }
    Ok(())
}

pub(super) fn apply_intruder_options(
    tab: &mut kibo::intruder::intruder_tool::AttackTab,
    opts: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    if let Some(v) = opts.get("baseline_request").and_then(Value::as_bool) {
        tab.options.baseline_request = v;
    }
    if let Some(v) = opts.get("store_requests").and_then(Value::as_bool) {
        tab.options.store_requests = v;
    }
    if let Some(v) = opts.get("store_responses").and_then(Value::as_bool) {
        tab.options.store_responses = v;
    }
    if let Some(v) = opts.get("store_full_payloads").and_then(Value::as_bool) {
        tab.options.store_full_payloads = v;
    }
    if let Some(v) = opts.get("redirects").and_then(Value::as_str) {
        match v {
            "never" | "onsite" | "inscope" | "always" => tab.options.redirects = v.to_owned(),
            other => return Err(format!("Unsupported redirects policy: {other}")),
        }
    }
    if let Some(v) = opts.get("cookies_in_redirects").and_then(Value::as_bool) {
        tab.options.cookies_in_redirects = v;
    }
    if let Some(pool) = opts.get("resource_pool").and_then(Value::as_str) {
        tab.pool.use_existing = true;
        tab.pool.existing = pool.trim().to_owned();
    }
    if let Some(v) = opts.get("retries").and_then(json_scalar_string) {
        tab.options.retries_text = v;
    }
    if let Some(v) = opts.get("retry_pause_ms").and_then(json_scalar_string) {
        tab.options.retry_pause_text = v;
    }
    if let Some(ap) = opts.get("auto_pause").and_then(Value::as_object) {
        if let Some(v) = ap.get("enabled").and_then(Value::as_bool) {
            tab.options.auto_pause = v;
        }
        if let Some(v) = ap.get("on_missing").and_then(Value::as_bool) {
            tab.options.pause_on_missing = v;
        }
        if let Some(v) = ap.get("regex").and_then(Value::as_bool) {
            tab.options.pause_regex = v;
        }
        if let Some(v) = ap.get("case_sensitive").and_then(Value::as_bool) {
            tab.options.pause_case_sensitive = v;
        }
        if let Some(arr) = ap.get("expressions").and_then(Value::as_array) {
            tab.options.pause_expressions = arr
                .iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect();
        }
    }
    Ok(())
}

pub(super) fn apply_intruder_grep(
    tab: &mut kibo::intruder::intruder_tool::AttackTab,
    grep: &serde_json::Map<String, Value>,
) {
    if let Some(m) = grep.get("match").and_then(Value::as_object) {
        let mode = m.get("mode").and_then(Value::as_str).unwrap_or("replace");
        if let Some(en) = m.get("enabled").and_then(Value::as_bool) {
            tab.options.flag_matches = en;
        } else {
            tab.options.flag_matches = true;
        }
        if let Some(arr) = m.get("expressions").and_then(Value::as_array) {
            let exprs: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            if mode == "append" {
                tab.options.grep_expressions.extend(exprs);
            } else {
                tab.options.grep_expressions = exprs;
            }
        }
        if let Some(v) = m.get("regex").and_then(Value::as_bool) {
            tab.options.match_regex = v;
        }
        if let Some(v) = m.get("case_sensitive").and_then(Value::as_bool) {
            tab.options.match_case_sensitive = v;
        }
        if let Some(v) = m.get("exclude_headers").and_then(Value::as_bool) {
            tab.options.match_exclude_headers = v;
        }
    }
    if let Some(extracts) = grep.get("extract").and_then(Value::as_array) {
        use kibo::intruder::response_grep::ExtractRule;
        let mut parsed = Vec::with_capacity(extracts.len());
        for ev in extracts {
            if let Some(eo) = ev.as_object() {
                parsed.push(ExtractRule {
                    name: eo
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    start_after: eo
                        .get("start_after")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    end_at: eo
                        .get("end_at")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    regex: eo
                        .get("regex")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    case_sensitive: eo
                        .get("case_sensitive")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    exclude_headers: eo
                        .get("exclude_headers")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                    max_length: eo
                        .get("max_length")
                        .and_then(Value::as_u64)
                        .unwrap_or(100) as usize,
                });
            }
        }
        tab.options.extract_enabled = !parsed.is_empty();
        tab.options.extracts = parsed;
    }
    if let Some(pg) = grep.get("payload_grep").and_then(Value::as_object) {
        if let Some(v) = pg.get("enabled").and_then(Value::as_bool) {
            tab.options.payload_grep_enabled = v;
        }
        if let Some(v) = pg.get("case_sensitive").and_then(Value::as_bool) {
            tab.options.payload_case_sensitive = v;
        }
        if let Some(v) = pg.get("exclude_headers").and_then(Value::as_bool) {
            tab.options.payload_exclude_headers = v;
        }
        if let Some(v) = pg.get("pre_encoded").and_then(Value::as_bool) {
            tab.options.payload_pre_encoded = v;
        }
    }
}

pub(super) fn intruder_extra_map(
    names: &[String],
    cells: &[kibo::intruder::attack_file::Cell],
) -> Value {
    use kibo::intruder::attack_file::Cell;
    let mut map = serde_json::Map::new();
    for (i, cell) in cells.iter().enumerate() {
        let key = names
            .get(i)
            .cloned()
            .unwrap_or_else(|| format!("col_{i}"));
        let val = match cell {
            Cell::Empty => Value::Null,
            Cell::Number(n) => json!(n),
            Cell::Flag(b) => json!(b),
            Cell::Text(s) => json!(s),
        };
        map.insert(key, val);
    }
    Value::Object(map)
}

pub(super) fn intruder_row_has_grep_match(r: &kibo::intruder::attack_file::SavedResult) -> bool {
    use kibo::intruder::attack_file::Cell;
    r.extra.iter().any(|c| match c {
        Cell::Flag(true) => true,
        Cell::Text(s) => !s.is_empty(),
        Cell::Number(n) => *n > 0,
        _ => false,
    })
}



pub(super) fn scope_rule_json(index: usize, rule: &Rule) -> Value {
    json!({
        "index": index,
        "enabled": rule.enabled,
        "exclude": rule.exclude,
        "subdomains": rule.subdomains,
        "target": rule.prefix(),
        "patterns": rule.patterns(),
    })
}




pub(super) fn run_batch_blocking(
    mut prepared_items: Vec<(usize, kibo::repeater::http_engine::PreparedRequest)>,
    mode: SendMode,
    rounds: usize,
    redact_secrets: bool,
) -> Result<Value, String> {
    if prepared_items.is_empty() {
        return Err("No prepared requests for batch execution.".into());
    }
    let truncated_from = if matches!(mode, SendMode::Parallel | SendMode::Current)
        && prepared_items.len() > MAX_REQUESTS
    {
        let original = prepared_items.len();
        prepared_items.truncate(MAX_REQUESTS);
        Some(original)
    } else {
        None
    };
    let outcomes = Arc::new(Mutex::new(Vec::<Value>::new()));
    let done_pair = Arc::new((Mutex::new((0usize, false)), std::sync::Condvar::new()));
    let total_tabs = prepared_items.len();

    struct CollectorSink {
        expected: usize,
        outcomes: Arc<Mutex<Vec<Value>>>,
        done: Arc<(Mutex<(usize, bool)>, std::sync::Condvar)>,
        redact: bool,
    }

    impl GroupTabSink for CollectorSink {
        fn mark_sending(&self, _tab_index: usize) {}
        fn show_result(
            &self,
            tab_index: usize,
            res: &kibo::race::outcome::CapturedResult,
            millis: i64,
        ) {
            let status = res.response.as_ref().map(|r| r.status_code());
            let raw_resp = res
                .response
                .as_ref()
                .map(|r| redact_raw_http(r.raw(), self.redact, 1024));
            if let Ok(mut guard) = self.outcomes.lock() {
                guard.push(json!({
                    "tab_index": tab_index,
                    "ok": true,
                    "status": status,
                    "duration_ms": millis,
                    "first_byte_ms": res.first_byte_millis,
                    "note": res.note,
                    "response": raw_resp,
                }));
            }
        }
        fn show_failure(&self, tab_index: usize, message: &str) {
            if let Ok(mut guard) = self.outcomes.lock() {
                guard.push(json!({
                    "tab_index": tab_index,
                    "ok": false,
                    "error": message,
                }));
            }
        }
        fn stop_waiting(&self, _tab_index: usize) {
            let (lock, cvar) = &*self.done;
            if let Ok(mut state) = lock.lock() {
                state.0 = state.0.saturating_add(1);
                if state.0 >= self.expected {
                    cvar.notify_all();
                }
            }
        }
        fn finish_report(&self, _report: &kibo::race::race_report::RaceReport) {
            let (lock, cvar) = &*self.done;
            if let Ok(mut state) = lock.lock() {
                state.1 = true;
                cvar.notify_all();
            }
        }
    }

    let mut all_rounds = Vec::with_capacity(rounds);
    for round in 0..rounds {
        if let Ok(mut g) = outcomes.lock() {
            g.clear();
        }
        if let Ok(mut c) = done_pair.0.lock() {
            *c = (0, false);
        }
        let sink: Arc<dyn GroupTabSink> = Arc::new(CollectorSink {
            expected: total_tabs,
            outcomes: Arc::clone(&outcomes),
            done: Arc::clone(&done_pair),
            redact: redact_secrets,
        });
        let cancel = CancelToken::new();
        match mode {
            SendMode::SequenceSingle | SendMode::SequenceSeparate => {
                let single = mode == SendMode::SequenceSingle;
                spawn_sequence_send(prepared_items.clone(), single, cancel.clone(), sink);
            }
            SendMode::Parallel | SendMode::Current => {
                let first = &prepared_items
                    .first()
                    .ok_or("No prepared requests for batch execution.")?
                    .1;
                let gs = build_group_send(
                    first.settings,
                    first.override_sni,
                    first.scope.clone(),
                    first.upstream_proxies.clone(),
                    cancel.clone(),
                );
                let tabs: Vec<PreparedTab> = prepared_items
                    .iter()
                    .map(|(slot, prep)| to_prepared_tab(*slot, prep))
                    .collect();
                if !gs.send(tabs, sink) {
                    return Err("Batch runner busy or empty.".into());
                }
            }
        }
        let (lock, cvar) = &*done_pair;
        if let Ok(mut guard) = lock.lock() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while guard.0 < total_tabs && !guard.1 {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    cancel.cancel();
                    return Err("Timed out waiting for batch/race execution.".into());
                }
                let res = cvar
                    .wait_timeout(guard, remaining)
                    .map_err(|_| "Batch lock poisoned.")?;
                guard = res.0;
                if res.1.timed_out() {
                    cancel.cancel();
                    return Err("Timed out waiting for batch/race execution.".into());
                }
            }
        }
        let round_outcomes = outcomes
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        all_rounds.push(json!({"round": round + 1, "outcomes": round_outcomes}));
    }

    let mut result = json!({
        "mode": format!("{mode:?}"),
        "rounds": rounds,
        "tab_count": total_tabs,
        "results": all_rounds,
    });
    if let Some(orig) = truncated_from
        && let Some(obj) = result.as_object_mut()
    {
        obj.insert("truncated_from".to_owned(), json!(orig));
        obj.insert("max_parallel_tabs".to_owned(), json!(MAX_REQUESTS));
    }
    Ok(result)
}

pub(super) fn tool_sequencer_analyze(args: &Value) -> Result<Value, String> {
    let tokens: Vec<String> = args
        .get("tokens")
        .and_then(Value::as_array)
        .ok_or("Missing tokens array.")?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let mut tool = SequencerTool::default();
    tool.append(&tokens.join("\n"))?;
    let report = tool.analyze_now()?;
    Ok(json!({
        "token_count": tokens.len(),
        "summary": report.summary,
        "characters": report.characters,
        "bits": report.bits,
    }))
}

pub(super) fn tool_comparer_diff(args: &Value) -> Result<Value, String> {
    const MAX_TOOL_DIFF_BYTES: usize = 512 * 1024;
    let left = arg_str(args, "left").ok_or("Missing left text.")?;
    let right = arg_str(args, "right").ok_or("Missing right text.")?;
    let left_bytes = left.as_bytes();
    let right_bytes = right.as_bytes();
    if left_bytes.len() > MAX_TOOL_DIFF_BYTES || right_bytes.len() > MAX_TOOL_DIFF_BYTES {
        return Err(format!(
            "Inputs exceed maximum diff size ({MAX_TOOL_DIFF_BYTES} bytes per side)."
        ));
    }
    let blocks = compare_bytes(left_bytes, right_bytes, DiffMode::Words);
    let diffs: Vec<Value> = blocks
        .iter()
        .filter(|b| b.kind != kibo::comparer::diff::Kind::Same)
        .take(50)
        .map(|b| {
            let ls = b.left.start.min(left_bytes.len());
            let le = b.left.end.min(left_bytes.len()).max(ls);
            let rs = b.right.start.min(right_bytes.len());
            let re = b.right.end.min(right_bytes.len()).max(rs);
            json!({
                "kind": format!("{:?}", b.kind),
                "left": String::from_utf8_lossy(&left_bytes[ls..le]),
                "right": String::from_utf8_lossy(&right_bytes[rs..re]),
            })
        })
        .collect();
    Ok(json!({"difference_blocks": diffs.len(), "blocks": diffs}))
}

pub(super) fn tool_hash_text(args: &Value) -> Result<Value, String> {
    let text = arg_str(args, "text").ok_or("Missing text.")?;
    let alg = arg_str(args, "algorithm").unwrap_or("sha256");
    let digest = match alg {
        "sha1" => {
            let mut h = Sha1::new();
            h.update(text.as_bytes());
            hex::encode(h.finalize())
        }
        "md5" => {
            let mut h = Md5::new();
            h.update(text.as_bytes());
            hex::encode(h.finalize())
        }
        _ => {
            let mut h = Sha256::new();
            h.update(text.as_bytes());
            hex::encode(h.finalize())
        }
    };
    Ok(json!({"algorithm": alg, "digest": digest}))
}

pub(super) fn tool_decode_jwt(args: &Value) -> Result<Value, String> {
    let token = arg_str(args, "token").ok_or("Missing token.")?.trim();
    let mut parts = token.split('.');
    let h_raw = parts.next().ok_or("Invalid JWT header segment.")?;
    let p_raw = parts.next().ok_or("Invalid JWT payload segment.")?;
    let sig_raw = parts.next().unwrap_or("");
    let decode_seg = |s: &str| -> Result<Value, String> {
        let padded = match s.len() % 4 {
            2 => format!("{s}=="),
            3 => format!("{s}="),
            _ => s.to_owned(),
        };
        let norm: String = padded
            .chars()
            .map(|c| match c {
                '-' => '+',
                '_' => '/',
                o => o,
            })
            .collect();
        let bytes = BASE64
            .decode(norm.as_bytes())
            .map_err(|_| "Invalid base64url in JWT.")?;
        serde_json::from_slice(&bytes).map_err(|_| "JWT segment is not valid JSON.".into())
    };
    Ok(json!({
        "header": decode_seg(h_raw)?,
        "payload": decode_seg(p_raw)?,
        "signature_present": !sig_raw.is_empty(),
    }))
}


// =========================================================================
// Agent Skills, Persistent Memory & Penetration Workflow Tool Handlers
// =========================================================================

