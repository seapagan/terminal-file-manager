use std::fmt::Write;

pub(super) fn append<'a>(out: &mut String, text: &'a [u8]) -> Option<&'a [u8]> {
    let negated = matches!(text.first(), Some(b'!' | b'^'));
    let mut tail = &text[usize::from(negated)..];
    let mut set = [false; 256];
    let mut previous = None;
    loop {
        let (&byte, rest) = tail.split_first()?;
        (tail, previous) = atom(&mut set, byte, rest, previous)?;
        if let Some(tail) = tail.strip_prefix(b"]") {
            regex_class(out, &set, negated);
            return Some(tail);
        }
    }
}

fn atom<'a>(
    set: &mut [bool; 256],
    byte: u8,
    tail: &'a [u8],
    previous: Option<u8>,
) -> Option<(&'a [u8], Option<u8>)> {
    if byte == b'-'
        && let Some(start) = previous
        && !tail.starts_with(b"]")
    {
        let (end, tail) = escaped(tail)?;
        if end >= start {
            set[usize::from(start)..=usize::from(end)].fill(true);
        }
        return Some((tail, None));
    }
    if byte == b'['
        && let Some((name, tail)) = class_name(tail)
    {
        named(set, name)?;
        return Some((tail, None));
    }
    let (byte, tail) = character(byte, tail)?;
    set[usize::from(byte)] = true;
    Some((tail, Some(byte)))
}

fn class_name(text: &[u8]) -> Option<(&[u8], &[u8])> {
    let name = text.strip_prefix(b":")?;
    let close = name.iter().position(|&byte| byte == b']')?;
    Some((name[..close].strip_suffix(b":")?, &name[close + 1..]))
}

fn escaped(text: &[u8]) -> Option<(u8, &[u8])> {
    let (&byte, tail) = text.split_first()?;
    character(byte, tail)
}

fn character(byte: u8, tail: &[u8]) -> Option<(u8, &[u8])> {
    if byte == b'\\' {
        let (&byte, rest) = tail.split_first()?;
        Some((byte, rest))
    } else {
        Some((byte, tail))
    }
}

fn regex_class(out: &mut String, set: &[bool; 256], negated: bool) {
    let includes = |b: u8| set[usize::from(b)] != negated && b != b'/';
    let mut bytes = (1..=u8::MAX).filter(|&b| includes(b)).peekable();
    if bytes.peek().is_none() {
        out.push_str(r"\x00");
        return;
    }
    out.push('[');
    while let Some(first) = bytes.next() {
        let mut last = first;
        while bytes.next_if(|&next| next - last == 1).is_some() {
            last += 1;
        }
        write!(out, r"\x{first:02x}").expect("writing to String");
        if last != first {
            write!(out, r"-\x{last:02x}").expect("writing to String");
        }
    }
    out.push(']');
}

type Ranges = &'static [(u8, u8)];

const NAMED_CLASSES: &[(&[u8], Ranges)] = &[
    (b"alnum", &[(b'0', b'9'), (b'A', b'Z'), (b'a', b'z')]),
    (b"alpha", &[(b'A', b'Z'), (b'a', b'z')]),
    (b"blank", &[(b'\t', b'\t'), (b' ', b' ')]),
    (b"cntrl", &[(0, 31), (127, 127)]),
    (b"digit", &[(b'0', b'9')]),
    (b"graph", &[(b'!', b'~')]),
    (b"lower", &[(b'a', b'z')]),
    (b"print", &[(b' ', b'~')]),
    (
        b"punct",
        &[(b'!', b'/'), (b':', b'@'), (b'[', b'`'), (b'{', b'~')],
    ),
    (b"space", &[(9, 13), (b' ', b' ')]),
    (b"upper", &[(b'A', b'Z')]),
    (b"xdigit", &[(b'0', b'9'), (b'A', b'F'), (b'a', b'f')]),
];

fn named(set: &mut [bool; 256], name: &[u8]) -> Option<()> {
    let (_, ranges) = NAMED_CLASSES.iter().find(|(class, _)| *class == name)?;
    for &(first, last) in *ranges {
        set[usize::from(first)..=usize::from(last)].fill(true);
    }
    Some(())
}
