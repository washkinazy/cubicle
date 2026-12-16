use std::fmt::Write;

const MAX_MATRIX_CELLS: usize = 256 * 1024;

/// Display exact changed source lines. Bound the LCS matrix for unusually
/// large rewrites and fall back to a complete replacement block.
pub(super) fn changes(before: &str, after: &str) -> String {
    let before: Vec<_> = before.split_inclusive('\n').collect();
    let after: Vec<_> = after.split_inclusive('\n').collect();
    let prefix = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    let before = &before[prefix..];
    let after = &after[prefix..];
    let suffix = before
        .iter()
        .rev()
        .zip(after.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let before = &before[..before.len() - suffix];
    let after = &after[..after.len() - suffix];
    if before.is_empty() && after.is_empty() {
        return "No changes from the loaded file.".into();
    }
    let rows = before.len() + 1;
    let cols = after.len() + 1;
    let mut result = String::new();
    if rows.saturating_mul(cols) > MAX_MATRIX_CELLS {
        let _ = writeln!(
            result,
            "@@ -{},{} +{},{} @@",
            prefix + 1,
            before.len(),
            prefix + 1,
            after.len()
        );
        for line in before {
            write_line(&mut result, '-', line);
        }
        for line in after {
            write_line(&mut result, '+', line);
        }
        return result;
    }

    let mut matrix = vec![0_u16; rows * cols];
    for i in (0..before.len()).rev() {
        for j in (0..after.len()).rev() {
            matrix[i * cols + j] = if before[i] == after[j] {
                matrix[(i + 1) * cols + j + 1] + 1
            } else {
                matrix[(i + 1) * cols + j].max(matrix[i * cols + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < before.len() || j < after.len() {
        if i < before.len() && j < after.len() && before[i] == after[j] {
            i += 1;
            j += 1;
            continue;
        }
        let _ = writeln!(
            result,
            "@@ old line {}, new line {} @@",
            prefix + i + 1,
            prefix + j + 1
        );
        while (i < before.len() || j < after.len())
            && (i == before.len() || j == after.len() || before[i] != after[j])
        {
            if i < before.len()
                && (j == after.len() || matrix[(i + 1) * cols + j] >= matrix[i * cols + j + 1])
            {
                write_line(&mut result, '-', before[i]);
                i += 1;
            } else {
                write_line(&mut result, '+', after[j]);
                j += 1;
            }
        }
    }
    result
}

fn write_line(output: &mut String, sign: char, line: &str) {
    if let Some(text) = line.strip_suffix("\r\n") {
        let _ = writeln!(output, "{sign} {text} ␍");
    } else if let Some(text) = line.strip_suffix('\n') {
        let _ = writeln!(output, "{sign} {text}");
    } else {
        let _ = writeln!(output, "{sign} {line}\n\\ No newline at end of file");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_keeps_disjoint_edits_separate_and_reports_endings() {
        let before = "alpha\nold\n# same\nend";
        let after = "alpha\nnew\n# same\nend\r\n";
        assert_eq!(
            changes(before, after),
            "@@ old line 2, new line 2 @@\n- old\n+ new\n@@ old line 4, new line 4 @@\n- end\n\\ No newline at end of file\n+ end ␍\n"
        );
    }

    #[test]
    fn large_replacement_keeps_exact_source_lines_without_a_large_matrix() {
        let before = "old\n".repeat(1024);
        let after = "new\n".repeat(1024);
        let diff = changes(&before, &after);
        assert_eq!(diff.matches("- old\n").count(), 1024);
        assert_eq!(diff.matches("+ new\n").count(), 1024);
    }
}
