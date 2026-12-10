//! The strict-only allowlist of pure crate calls.
//!
//! Strict emit has no helper process, so a crate call can only run when its
//! result is expressible as Luau over the plugin API. Each call below has a
//! direct lowering with the same observable value. Anything else under an
//! allowlisted crate root fails at the call site with its source position.

use std::collections::BTreeSet;

/// One lowering that may be emitted into a strict script.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Helper {
    HexEncode,
    HexDecode,
    JsonPretty,
    Memchr,
}

impl Helper {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::HexEncode => "__pure_encode_hex",
            Self::HexDecode => "__pure_decode_hex",
            Self::JsonPretty => "__pure_json_pretty",
            Self::Memchr => "__pure_memchr",
        }
    }

    pub(crate) fn source(self) -> &'static str {
        match self {
            Self::HexEncode => concat!(
                "local function __pure_encode_hex(__bytes)\n",
                "  local __digits = \"0123456789abcdef\"\n",
                "  local __out, __n = {}, #__bytes\n",
                "  for __i = 1, __n do\n",
                "    local __byte = string.byte(__bytes, __i)\n",
                "    local __high = math.floor(__byte / 16) + 1\n",
                "    local __low = (__byte % 16) + 1\n",
                "    __out[#__out + 1] = string.sub(__digits, __high, __high)\n",
                "    __out[#__out + 1] = string.sub(__digits, __low, __low)\n",
                "  end\n",
                "  return table.concat(__out)\n",
                "end\n"
            ),
            Self::HexDecode => concat!(
                "local function __pure_hex_value(__byte)\n",
                "  if __byte >= 48 and __byte <= 57 then return __byte - 48 end\n",
                "  if __byte >= 97 and __byte <= 102 then return __byte - 87 end\n",
                "  if __byte >= 65 and __byte <= 70 then return __byte - 55 end\n",
                "  return nil\n",
                "end\n",
                "local function __pure_decode_hex(__text)\n",
                "  local __out, __n, __i = {}, #__text, 1\n",
                "  while __i + 1 <= __n do\n",
                "    local __high = __pure_hex_value(string.byte(__text, __i))\n",
                "    local __low = __pure_hex_value(string.byte(__text, __i + 1))\n",
                "    if __high and __low then\n",
                "      __out[#__out + 1] = string.char(__high * 16 + __low)\n",
                "    end\n",
                "    __i += 2\n",
                "  end\n",
                "  return table.concat(__out)\n",
                "end\n"
            ),
            // Layout matches serde_json pretty on a Value: sorted keys,
            // two-space indent, empty containers inline. Scalars delegate to
            // the host compact encoder. Struct definition order is dropped by
            // Luau tables, so the emit arm rejects struct literals and struct
            // values carried by variables sort like a Value. Empty tables use
            // the array metatable marker. Sparse integer keys and holes fail
            // closed instead of printing as nulls.
            // Integral floats held as Luau integers print as integers,
            // matching the host compact encoder.
            Self::JsonPretty => concat!(
                "local function __pure_json_pretty_render(__value, __depth)\n",
                "  if __depth > 512 then\n",
                "    return nil, \"value is nested too deeply to pretty print\"\n",
                "  end\n",
                "  local __kind = type(__value)\n",
                "  if __kind == \"string\" or __kind == \"number\" or __kind == \"boolean\" or __kind == \"nil\" then\n",
                "    local __text = noctalia.json.encode(__value)\n",
                "    return __text\n",
                "  end\n",
                "  if __kind ~= \"table\" then\n",
                "    return nil, \"value of type \" .. __kind .. \" cannot be pretty printed as JSON\"\n",
                "  end\n",
                "  local __meta = getmetatable(__value)\n",
                "  local __marked = type(__meta) == \"table\" and __meta.__noctalia_array\n",
                "  local __length = #__value\n",
                "  local __count, __ints, __strings, __others = 0, 0, 0, 0\n",
                "  for __key in pairs(__value) do\n",
                "    __count += 1\n",
                "    if type(__key) == \"string\" then\n",
                "      __strings += 1\n",
                "    elseif type(__key) == \"number\" and math.floor(__key) == __key then\n",
                "      __ints += 1\n",
                "    else\n",
                "      __others += 1\n",
                "    end\n",
                "  end\n",
                "  local __array = __marked or (__length > 0 and __ints == __count and __count == __length)\n",
                "  if __array then\n",
                "    if __count ~= __length or __strings > 0 or __others > 0 then\n",
                "      return nil, \"array has holes or non-integer keys and cannot be pretty printed exactly\"\n",
                "    end\n",
                "    if __length == 0 then\n",
                "      return \"[]\"\n",
                "    end\n",
                "    local __parts = {}\n",
                "    for __i = 1, __length do\n",
                "      if __value[__i] == nil then\n",
                "        return nil, \"array has holes and cannot be pretty printed exactly\"\n",
                "      end\n",
                "      local __item, __err = __pure_json_pretty_render(__value[__i], __depth + 1)\n",
                "      if __err then\n",
                "        return nil, __err\n",
                "      end\n",
                "      __parts[#__parts + 1] = string.rep(\"  \", __depth + 1) .. __item\n",
                "    end\n",
                "    return \"[\\n\" .. table.concat(__parts, \",\\n\") .. \"\\n\" .. string.rep(\"  \", __depth) .. \"]\"\n",
                "  end\n",
                "  if __others > 0 then\n",
                "    return nil, \"table keys must be strings or integers to pretty print as JSON\"\n",
                "  end\n",
                "  if __strings == 0 and __ints > 0 then\n",
                "    return nil, \"sparse integer-keyed table cannot be pretty printed exactly\"\n",
                "  end\n",
                "  if __count == 0 then\n",
                "    return \"{}\"\n",
                "  end\n",
                "  local __entries = {}\n",
                "  for __key, __item in pairs(__value) do\n",
                "    local __name = __key\n",
                "    if type(__key) ~= \"string\" then\n",
                "      __name = tostring(__key)\n",
                "    end\n",
                "    __entries[#__entries + 1] = { __name, __item }\n",
                "  end\n",
                "  table.sort(__entries, function(__a, __b) return __a[1] < __b[1] end)\n",
                "  local __parts = {}\n",
                "  local __previous = nil\n",
                "  for _, __entry in ipairs(__entries) do\n",
                "    if __entry[1] == __previous then\n",
                "      return nil, \"duplicate JSON object key cannot be pretty printed exactly\"\n",
                "    end\n",
                "    __previous = __entry[1]\n",
                "    local __item, __err = __pure_json_pretty_render(__entry[2], __depth + 1)\n",
                "    if __err then\n",
                "      return nil, __err\n",
                "    end\n",
                "    local __key_text = noctalia.json.encode(__entry[1])\n",
                "    __parts[#__parts + 1] = string.rep(\"  \", __depth + 1) .. __key_text .. \": \" .. __item\n",
                "  end\n",
                "  return \"{\\n\" .. table.concat(__parts, \",\\n\") .. \"\\n\" .. string.rep(\"  \", __depth) .. \"}\"\n",
                "end\n",
                "local function __pure_json_pretty(__value)\n",
                "  local __text, __err = __pure_json_pretty_render(__value, 0)\n",
                "  if __err then\n",
                "    return nil, __err\n",
                "  end\n",
                "  return __text, nil\n",
                "end\n"
            ),
            // The needle is one byte. Escape it when it is a Luau
            // pattern magic character, then convert the 1-based
            // `string.find` position to Rust's 0-based index.
            Self::Memchr => concat!(
                "local function __pure_memchr(__byte, __haystack)\n",
                "  local __needle = string.char(__byte)\n",
                "  if string.find(__needle, \"^[%^%$%(%)%%%.%[%]%*%+%-%?]$\") then __needle = \"%\" .. __needle end\n",
                "  local __at = string.find(__haystack, __needle, 1, false)\n",
                "  if __at then return __at - 1 end\n",
                "  return nil\n",
                "end\n"
            ),
        }
    }
}

/// How an allowed call lowers to Luau.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Lowering {
    /// The value already has the Luau shape Rust serializes to.
    Identity,
    JsonEncode,
    JsonDecode,
    EmptyMap,
    Helper(Helper),
}

/// One allowed call and the number of arguments it takes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Call {
    pub(crate) lowering: Lowering,
    pub(crate) arity: usize,
}

static CALLS: &[(&str, Call)] = &[
    (
        "serde_json::to_vec",
        Call {
            lowering: Lowering::JsonEncode,
            arity: 1,
        },
    ),
    (
        "serde_json::to_string_pretty",
        Call {
            lowering: Lowering::Helper(Helper::JsonPretty),
            arity: 1,
        },
    ),
    (
        "serde_json::from_slice",
        Call {
            lowering: Lowering::JsonDecode,
            arity: 1,
        },
    ),
    (
        "serde_json::to_value",
        Call {
            lowering: Lowering::Identity,
            arity: 1,
        },
    ),
    (
        "serde_json::Map::new",
        Call {
            lowering: Lowering::EmptyMap,
            arity: 0,
        },
    ),
    (
        "noctalia_rs::bytes::encode_hex",
        Call {
            lowering: Lowering::Helper(Helper::HexEncode),
            arity: 1,
        },
    ),
    (
        "noctalia_rs::bytes::decode_hex",
        Call {
            lowering: Lowering::Helper(Helper::HexDecode),
            arity: 1,
        },
    ),
    (
        "memchr",
        Call {
            lowering: Lowering::Helper(Helper::Memchr),
            arity: 2,
        },
    ),
    (
        "memchr::memchr",
        Call {
            lowering: Lowering::Helper(Helper::Memchr),
            arity: 2,
        },
    ),
];

/// Crate roots covered by this lowering table. Other roots keep the compiler's
/// existing strict checks; serde derives and std time reads need no new call
/// lowering.
static ROOTS: &[&str] = &["serde_json", "noctalia_rs::bytes", "memchr"];

pub(crate) fn call(name: &str) -> Option<Call> {
    CALLS
        .iter()
        .find(|(path, _)| *path == name)
        .map(|(_, call)| *call)
}

/// Whether a name belongs to a crate in the allowlist.
pub(crate) fn allowlisted(name: &str) -> bool {
    ROOTS
        .iter()
        .any(|root| name == *root || name.starts_with(&format!("{root}::")))
}

/// Helpers used by the calls in `used`, in emission order.
pub(crate) fn helpers(used: &BTreeSet<Helper>) -> String {
    used.iter()
        .map(|helper| helper.source())
        .collect::<String>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_covers_exact_paths_only() {
        assert!(allowlisted("serde_json::to_string_pretty"));
        assert!(allowlisted("noctalia_rs::bytes::decode_hex"));
        assert!(!allowlisted("serde_jsonish::to_vec"));
        assert!(!allowlisted("local::to_vec"));
        assert!(call("serde_json::to_vec").is_some());
        assert!(call("serde_json::to_string_pretty").is_some());
        assert_eq!(call("serde_json::to_string_pretty").unwrap().arity, 1);
    }
}
