//! Gregorian SYSTEMTIME and the en-US / ja-JP formatting subset.
use super::*;

const EPOCH: u64 = 132_223_104_000_000_000;

fn valid_date(y: u16, m: u16, d: u16) -> bool {
    (1601..=30827).contains(&y)
        && (1..=12).contains(&m)
        && (1..=days_in_month(y.into(), m.into()) as u16).contains(&d)
}
fn valid_time(h: u16, min: u16, sec: u16, ms: u16) -> bool {
    h < 24 && min < 60 && sec < 60 && ms < 1000
}

pub(super) fn checked_filetime(fields: [u16; 7]) -> Option<u64> {
    let [y, mo, d, h, mi, s, ms] = fields;
    (valid_date(y, mo, d) && valid_time(h, mi, s, ms))
        .then(|| ymdhms_to_filetime(y, mo, d, h, mi, s, ms))
}

pub(crate) fn now(us: u64) -> [u16; 8] {
    let (y, mo, dow, d, h, mi, s, ms) = filetime_to_ymdhms(EPOCH + us * 10);
    [y, mo, dow, d, h, mi, s, ms]
}

fn date_string(pattern: &str, time: bool, fields: [u16; 8], jp: bool) -> String {
    use std::fmt::Write;
    let [year, mon, dow, day, hour, min, sec, _] = fields;
    const MONTH: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const DAY: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const JP_DAY: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];
    let mut out = String::new();
    let mut literal = false;
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.next_if_eq(&c).is_some() {
                out.push(c);
            } else {
                literal = !literal;
            }
            continue;
        }
        if literal || !(if time { "Hhmst" } else { "yMd" }).contains(c) {
            out.push(c);
            continue;
        }
        let mut n = 1;
        while chars.next_if_eq(&c).is_some() {
            n += 1;
        }
        let number = match c {
            'y' if n >= 3 => {
                let _ = write!(out, "{year:04}");
                continue;
            }
            'y' => year % 100,
            'M' if n >= 3 => {
                if jp {
                    let _ = write!(out, "{mon}月");
                } else {
                    let s = MONTH[mon as usize - 1];
                    out.push_str(if n == 3 { &s[..3] } else { s });
                }
                continue;
            }
            'M' => mon,
            'd' if n >= 3 => {
                if jp {
                    out.push_str(JP_DAY[dow as usize]);
                    if n >= 4 {
                        out.push_str("曜日");
                    }
                } else {
                    let s = DAY[dow as usize];
                    out.push_str(if n == 3 { &s[..3] } else { s });
                }
                continue;
            }
            'd' => day,
            'H' => hour,
            'h' => (hour + 11) % 12 + 1,
            'm' => min,
            's' => sec,
            't' => {
                let am = if jp {
                    ["午前", "午後"]
                } else {
                    ["AM", "PM"]
                }[(hour >= 12) as usize];
                out.extend(am.chars().take(n.min(2)));
                continue;
            }
            _ => unreachable!(),
        };
        if n == 1 {
            let _ = write!(out, "{number}");
        } else {
            let _ = write!(out, "{number:02}");
        }
    }
    out
}

pub(super) fn format(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let wide = n.ends_with('W');
    let time = n.starts_with("GetTime");
    let jp = a[0] & 0xffff == 0x411;
    let flags = a[1] & !0x8000_0000;
    if (a[3] != 0 && a[1] != 0)
        || (time && flags & !15 != 0)
        || (!time && !matches!(flags, 0 | 1 | 2 | 8))
    {
        return fail(m, 1004, 0);
    }
    let mut fields = now(m.clock_us);
    if a[2] != 0 {
        let raw = m.memory.bytes(a[2], 16)?;
        for (v, bytes) in fields.iter_mut().zip(raw.as_chunks::<2>().0) {
            *v = u16::from_le_bytes(*bytes);
        }
    }
    let [y, mo, _, day, h, mi, s, ms] = fields;
    if time {
        if !valid_time(h, mi, s, ms) {
            return fail(m, 87, 0);
        }
    } else {
        let Some(ft) = checked_filetime([y, mo, day, 0, 0, 0, 0]) else {
            return fail(m, 87, 0);
        };
        fields[2] = filetime_to_ymdhms(ft).2;
    }
    let pattern = if a[3] != 0 {
        read_str(m, a[3], wide)?
    } else if time {
        let mut pat = if jp || flags & 8 != 0 {
            "HH".to_owned()
        } else {
            "h".to_owned()
        };
        if flags & 1 == 0 {
            pat.push_str(":mm");
            if flags & 2 == 0 {
                pat.push_str(":ss");
            }
        }
        if !jp && flags & 4 == 0 {
            pat.push_str(" tt");
        }
        pat
    } else {
        match (jp, flags) {
            (true, 2) => "yyyy'年'M'月'd'日'",
            (true, 8) => "yyyy'年'M'月'",
            (true, _) => "yyyy/MM/dd",
            (false, 2) => "dddd, MMMM d, yyyy",
            (false, 8) => "MMMM yyyy",
            _ => "M/d/yyyy",
        }
        .to_owned()
    };
    let output = date_string(&pattern, time, fields, jp);
    let size = 1 + if wide {
        output.encode_utf16().count()
    } else {
        encoding_rs::SHIFT_JIS.encode(&output).0.len()
    } as u32;
    if a[5] == 0 {
        return Ok(size);
    }
    if a[4] == 0 || a[5] > i32::MAX as u32 {
        return fail(m, 87, 0);
    }
    if a[5] < size {
        return fail(m, 122, 0);
    }
    write_str(m, &output, a[4], a[5], wide)?;
    Ok(size)
}
