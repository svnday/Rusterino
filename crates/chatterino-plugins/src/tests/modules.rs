//! `chatterino.json` and `c2.DateTime`.

use super::*;

#[test]
fn chatterinos_json_scripts() {
    let mut env = Env::with(&[], "");
    env.chatterino_script("parse", include_str!("../../tests/lua/json/parse.lua"));
    let message = "check_err(c2.Message.new({}))\n";
    let stringify = include_str!("../../tests/lua/json/stringify.lua");
    let stringify = stringify.replace("\r\n", "\n");
    assert!(stringify.contains(message));
    // Until plugins can make messages.
    env.chatterino_script("stringify", &stringify.replace(message, ""));
}

#[test]
fn chatterinos_datetime_script() {
    let mut env = Env::with(&[], "");
    env.chatterino_script(
        "datetime",
        include_str!("../../tests/lua/datetime/basic.lua"),
    );
}

#[test]
fn json_values() {
    let mut env = Env::with(&[], "json = require('chatterino.json')");
    env.script::<()>(
        r#"
        local v = json.parse('{"a": [1, 2.5, "x", true, false, null], "b": {"c": -3}, "d": 1e2}')
        assert(#v.a == 6 and v.a[1] == 1 and v.a[6] == json.null and v.b.c == -3)
        assert(math.type(v.a[1]) == "integer" and math.type(v.d) == "float")
        assert(tostring(json.null) == "null" and json.null ~= nil and type(json.null) == "userdata")
        assert(json.parse('"\\u00e9\\ud83d\\ude00\\n\\/"') == "é😀\n/")
        assert(json.parse(12) == 12)
        assert(math.type(json.parse('9223372036854775807')) == "integer")
        assert(math.type(json.parse('9223372036854775808')) == "float")

        assert(json.stringify({ [0] = json.null }) == "[]" and json.stringify({}) == "{}")
        assert(json.stringify({ 1, "two", true, json.null, 2.5, 1e100, -0.0 })
            == '[1,"two",true,null,2.5,1e100,-0.0]')
        assert(json.stringify("quote\" slash\\ nl\n tab\t ctl\1 é") == '"quote\\" slash\\\\ nl\\n tab\\t ctl\\u0001 é"')
        assert(json.stringify({ a = { 1, { b = {} } } }, { pretty = true })
            == '{\n    "a": [\n        1,\n        {\n            "b": {}\n        }\n    ]\n}')
        -- Options of the wrong type are the defaults.
        assert(json.stringify({ 1 }, { pretty = 1 }) == "[1]")
        assert(json.stringify({ 1 }, { pretty = true, indent_size = "x", indent_char = 7 }) == "[\n    1\n]")
        assert(json.stringify({ 1 }, "pretty") == "[1]")

        local function fails(want, f, ...)
            local ok, err = pcall(f, ...)
            assert(not ok and type(err) == "string" and err:find(want, 1, true), tostring(err))
        end
        fails("Failed to parse JSON: trailing junk", json.parse, '{"a": 1} x')
        fails("Failed to parse JSON: too deep", json.parse, ('['):rep(300) .. (']'):rep(300))
        fails("Failed to parse JSON: ", json.parse, '{"foo": 1,}', { allow_comments = true })
        fails("expected at least one argument", json.parse)
        fails("string expected, got table", json.parse, {})
        fails("expected at at least one argument", json.stringify)
        fails("Object key was not a string, got number", json.stringify, { 1, a = 2 })
        fails("Table keys can't be negative integers", json.stringify, { [-1] = 1 })
        fails("Unsupported type: function", json.stringify, { f = print })
        fails("Failed to format number", json.stringify, 0 / 0)
        fails("Table is too big", json.stringify, { [2000000] = 1 })
        "#,
    )
    .unwrap();
}

#[test]
fn dates() {
    let mut env = Env::with(&[], "DateTime = c2.DateTime");
    env.script::<()>(
        r#"
        local t = DateTime.from_unix_milliseconds(1700000000123)
        assert(t:is_local() and not t:is_utc())
        assert(t:to_unix_milliseconds() == 1700000000123 and t:to_unix_seconds() == 1700000000)
        local utc = t:to_utc()
        assert(tostring(utc) == "2023-11-14T22:13:20.123Z" and utc:to_iso_string() == tostring(utc))
        assert(utc:to_iso_string_without_ms() == "2023-11-14T22:13:20Z")
        assert(tostring(DateTime.from_unix_seconds(1700000000):to_utc()) == "2023-11-14T22:13:20.000Z")
        local parsed = DateTime.from_iso_string("2023-11-14T22:13:20.123Z")
        assert(parsed == utc and parsed == t and parsed <= utc)
        assert(parsed < DateTime.from_unix_seconds(1700000001))
        assert(DateTime.from_iso_string("nonsense"):to_iso_string() == "")
        -- Toward zero, before 1970 too.
        assert(DateTime.from_unix_milliseconds(-1500):to_unix_seconds() == -1)
        -- Other things are never equal.
        assert(t ~= "x" and t ~= {} and t ~= c2.Channel.by_name("mm2pl"))
        assert(not pcall(function() return t < 1 end))
        -- The ends of time.
        for _, ms in ipairs({ math.maxinteger, math.mininteger, 8210266876799999, -8334601228800000 }) do
            for _, time in ipairs({ DateTime.from_unix_milliseconds(ms), DateTime.from_unix_seconds(ms) }) do
                assert(type(time:to_iso_string()) == "string")
                assert(type(time:to_utc():to_iso_string_without_ms()) == "string")
                tostring(time)
            end
        end
        "#,
    )
    .unwrap();
}
