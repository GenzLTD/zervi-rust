use std::io::{Cursor, Write};

use super::{ats_optimizer::AtsAnalysis, resume_optimizer::OptimizedResume};

/// Word文档生成器
pub struct DocumentGenerator;

/// 段落中的一个文本 run（对应 docx-rs 的 `Run`）。
struct RunSpec {
    text: String,
    /// 字号（半磅，写入 `w:sz w:val`）。
    size: u32,
    bold: bool,
    italic: bool,
    color: Option<&'static str>,
}

impl RunSpec {
    fn new(text: impl Into<String>, size: u32) -> Self {
        Self {
            text: text.into(),
            size,
            bold: false,
            italic: false,
            color: None,
        }
    }

    fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    fn color(mut self, color: &'static str) -> Self {
        self.color = Some(color);
        self
    }
}

/// 段落（对应 docx-rs 的 `Paragraph`）。
struct ParagraphSpec {
    runs: Vec<RunSpec>,
    center: bool,
}

impl ParagraphSpec {
    fn new(run: RunSpec) -> Self {
        Self {
            runs: vec![run],
            center: false,
        }
    }

    fn center(mut self) -> Self {
        self.center = true;
        self
    }
}

const CONTENT_TYPES_XML: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
    r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
    r#"<Default Extension="xml" ContentType="application/xml"/>"#,
    r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
    r#"</Types>"#
);

const RELS_XML: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
    r#"</Relationships>"#
);

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_document_xml(paragraphs: &[ParagraphSpec]) -> String {
    let mut xml = String::from(concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#
    ));

    for paragraph in paragraphs {
        xml.push_str("<w:p>");
        if paragraph.center {
            xml.push_str(r#"<w:pPr><w:jc w:val="center"/></w:pPr>"#);
        }
        for run in &paragraph.runs {
            xml.push_str("<w:r><w:rPr>");
            if run.bold {
                xml.push_str("<w:b/>");
            }
            if run.italic {
                xml.push_str("<w:i/>");
            }
            if let Some(color) = run.color {
                xml.push_str(&format!(r#"<w:color w:val="{}"/>"#, color));
            }
            if run.size > 0 {
                xml.push_str(&format!(r#"<w:sz w:val="{}"/>"#, run.size));
            }
            xml.push_str("</w:rPr>");
            xml.push_str(&format!(
                r#"<w:t xml:space="preserve">{}</w:t>"#,
                escape_xml(&run.text)
            ));
            xml.push_str("</w:r>");
        }
        xml.push_str("</w:p>");
    }

    xml.push_str(r#"<w:sectPr/></w:body></w:document>"#);
    xml
}

/// 把段落打成最小可用的 DOCX（OOXML 包）。
fn pack_docx(paragraphs: &[ParagraphSpec]) -> Result<Vec<u8>, anyhow::Error> {
    use zip::write::SimpleFileOptions;

    let document_xml = render_document_xml(paragraphs);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let cursor = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    writer.start_file("[Content_Types].xml", options)?;
    writer.write_all(CONTENT_TYPES_XML.as_bytes())?;
    writer.start_file("_rels/.rels", options)?;
    writer.write_all(RELS_XML.as_bytes())?;
    writer.start_file("word/document.xml", options)?;
    writer.write_all(document_xml.as_bytes())?;

    let cursor = writer.finish()?;
    Ok(cursor.into_inner())
}

impl DocumentGenerator {
    /// 生成优化后的简历Word文档
    ///
    /// # Errors
    ///
    /// DOCX 打包写入失败时返回错误。
    pub async fn generate_optimized_resume(
        optimized: &OptimizedResume,
        ats_analysis: &AtsAnalysis,
        _original_name: &str,
    ) -> Result<Vec<u8>, anyhow::Error> {
        tracing::info!("📝 开始生成优化后的简历文档");

        let mut paragraphs = Vec::new();

        // 1. 标题
        paragraphs.push(ParagraphSpec::new(RunSpec::new("优化后的简历", 32).bold()).center());

        // 2. ATS评分展示
        paragraphs.push(ParagraphSpec::new(
            RunSpec::new(
                format!(
                    "ATS优化评分: {} → {} (+{}分)",
                    ats_analysis.ats_score,
                    optimized.estimated_ats_score,
                    optimized.estimated_ats_score - ats_analysis.ats_score
                ),
                24,
            )
            .color("2E7D32"),
        ));

        paragraphs.push(ParagraphSpec::new(RunSpec::new("", 0)));

        // 3. 个人简介
        paragraphs.push(ParagraphSpec::new(RunSpec::new("个人简介", 28).bold()));
        paragraphs.push(ParagraphSpec::new(RunSpec::new(
            &optimized.optimized_summary,
            20,
        )));

        paragraphs.push(ParagraphSpec::new(RunSpec::new("", 0)));

        // 4. 核心技能
        paragraphs.push(ParagraphSpec::new(RunSpec::new("核心技能", 28).bold()));
        for skill in &optimized.optimized_skills {
            paragraphs.push(ParagraphSpec::new(RunSpec::new(
                format!("• {}: {}", skill.skill, skill.description),
                20,
            )));
        }

        paragraphs.push(ParagraphSpec::new(RunSpec::new("", 0)));

        // 5. 工作经历
        paragraphs.push(ParagraphSpec::new(RunSpec::new("工作经历", 28).bold()));
        for exp in &optimized.optimized_experience {
            // 公司和职位
            paragraphs.push(ParagraphSpec::new(
                RunSpec::new(format!("{} - {}", exp.company, exp.position), 24).bold(),
            ));

            // 时间
            paragraphs.push(ParagraphSpec::new(
                RunSpec::new(&exp.duration, 20).italic().color("666666"),
            ));

            // 成就（STAR法则）
            for achievement in &exp.achievements {
                paragraphs.push(ParagraphSpec::new(RunSpec::new(
                    format!("  {}", achievement),
                    20,
                )));
            }

            paragraphs.push(ParagraphSpec::new(RunSpec::new("", 0)));
        }

        // 6. 优化亮点
        paragraphs.push(ParagraphSpec::new(RunSpec::new("优化亮点", 28).bold()));
        for highlight in &optimized.improvement_highlights {
            paragraphs.push(ParagraphSpec::new(
                RunSpec::new(format!("✓ {}", highlight), 20).color("1976D2"),
            ));
        }

        paragraphs.push(ParagraphSpec::new(RunSpec::new("", 0)));

        // 7. 新增关键词
        if !optimized.added_keywords.is_empty() {
            paragraphs.push(ParagraphSpec::new(RunSpec::new("新增关键词", 24).bold()));
            paragraphs.push(ParagraphSpec::new(RunSpec::new(
                optimized.added_keywords.join("、"),
                20,
            )));
        }

        // 生成文档
        let result = pack_docx(&paragraphs)?;
        tracing::info!("✅ Word文档生成完成，大小: {} bytes", result.len());

        Ok(result)
    }

    /// 生成ATS分析报告
    ///
    /// # Errors
    ///
    /// DOCX 打包写入失败时返回错误。
    pub async fn generate_ats_report(
        ats_analysis: &AtsAnalysis,
        file_name: &str,
    ) -> Result<Vec<u8>, anyhow::Error> {
        tracing::info!("📊 开始生成ATS分析报告");

        let mut paragraphs = Vec::new();

        // 标题
        paragraphs.push(ParagraphSpec::new(RunSpec::new("ATS兼容性分析报告", 32).bold()).center());
        paragraphs.push(
            ParagraphSpec::new(RunSpec::new(format!("文件: {}", file_name), 20).italic()).center(),
        );
        paragraphs.push(ParagraphSpec::new(RunSpec::new("", 0)));

        // 总体评分
        paragraphs.push(ParagraphSpec::new(RunSpec::new("总体评分", 28).bold()));

        let score_color = if ats_analysis.ats_score >= 80 {
            "2E7D32"
        } else if ats_analysis.ats_score >= 60 {
            "F57C00"
        } else {
            "D32F2F"
        };

        paragraphs.push(ParagraphSpec::new(
            RunSpec::new(format!("ATS评分: {}/100", ats_analysis.ats_score), 24)
                .bold()
                .color(score_color),
        ));
        paragraphs.push(ParagraphSpec::new(RunSpec::new(
            format!("关键词密度: {}/100", ats_analysis.keyword_density),
            20,
        )));
        paragraphs.push(ParagraphSpec::new(RunSpec::new(
            format!("结构评分: {}/100", ats_analysis.structure_score),
            20,
        )));

        paragraphs.push(ParagraphSpec::new(RunSpec::new("", 0)));

        // 缺失关键词
        if !ats_analysis.missing_keywords.is_empty() {
            paragraphs.push(ParagraphSpec::new(RunSpec::new("缺失关键词", 28).bold()));

            for keyword in &ats_analysis.missing_keywords {
                let importance_color = match keyword.importance.as_str() {
                    "high" => "D32F2F",
                    "medium" => "F57C00",
                    _ => "666666",
                };

                paragraphs.push(ParagraphSpec::new(
                    RunSpec::new(
                        format!(
                            "• {} [{}] - {}",
                            keyword.keyword, keyword.importance, keyword.reason
                        ),
                        20,
                    )
                    .color(importance_color),
                ));
            }

            paragraphs.push(ParagraphSpec::new(RunSpec::new("", 0)));
        }

        // 关键词优化建议
        if !ats_analysis.keyword_suggestions.is_empty() {
            paragraphs.push(ParagraphSpec::new(
                RunSpec::new("关键词优化建议", 28).bold(),
            ));

            for suggestion in &ats_analysis.keyword_suggestions {
                paragraphs.push(ParagraphSpec::new(RunSpec::new(
                    format!("当前: {}", suggestion.current),
                    20,
                )));
                paragraphs.push(ParagraphSpec::new(
                    RunSpec::new(format!("建议: {}", suggestion.suggested), 20).color("1976D2"),
                ));
                paragraphs.push(ParagraphSpec::new(
                    RunSpec::new(format!("原因: {}", suggestion.reason), 18).italic(),
                ));
                paragraphs.push(ParagraphSpec::new(RunSpec::new("", 0)));
            }
        }

        // 结构问题
        if !ats_analysis.structure_issues.is_empty() {
            paragraphs.push(ParagraphSpec::new(RunSpec::new("结构优化建议", 28).bold()));

            for issue in &ats_analysis.structure_issues {
                paragraphs.push(ParagraphSpec::new(RunSpec::new(
                    format!("问题: {}", issue.issue),
                    20,
                )));
                paragraphs.push(ParagraphSpec::new(
                    RunSpec::new(format!("建议: {}", issue.suggestion), 20).color("1976D2"),
                ));
                paragraphs.push(ParagraphSpec::new(RunSpec::new("", 0)));
            }
        }

        // 总体建议
        if !ats_analysis.overall_suggestions.is_empty() {
            paragraphs.push(ParagraphSpec::new(RunSpec::new("总体建议", 28).bold()));

            for suggestion in &ats_analysis.overall_suggestions {
                paragraphs.push(ParagraphSpec::new(RunSpec::new(
                    format!("✓ {}", suggestion),
                    20,
                )));
            }
        }

        // 生成文档
        let result = pack_docx(&paragraphs)?;
        tracing::info!("✅ ATS报告生成完成，大小: {} bytes", result.len());

        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_document_xml_escapes_text() {
        let xml = render_document_xml(&[ParagraphSpec::new(
            RunSpec::new("A & B < C \"D\"", 20).bold(),
        )]);
        assert!(xml.contains("A &amp; B &lt; C &quot;D&quot;"));
        assert!(xml.contains("<w:b/>"));
        assert!(xml.contains(r#"<w:sz w:val="20"/>"#));
    }

    #[test]
    fn pack_docx_contains_required_parts() {
        let bytes = pack_docx(&[ParagraphSpec::new(RunSpec::new("hello", 20))])
            .expect("pack_docx should succeed");
        let mut archive =
            zip::ZipArchive::new(Cursor::new(bytes)).expect("packed docx should be a zip archive");
        for name in ["[Content_Types].xml", "_rels/.rels", "word/document.xml"] {
            assert!(archive.by_name(name).is_ok(), "missing {name}");
        }
    }
}
