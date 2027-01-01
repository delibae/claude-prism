import { describe, it, expect } from "vitest";
import {
  searchTemplates,
  getTemplateById,
  getTemplatesByCategory,
  getTemplateSkeleton,
  getAllTemplates,
} from "@/lib/template-registry";

describe("template-registry", () => {
  describe("getAllTemplates", () => {
    it("returns a non-empty array", () => {
      const all = getAllTemplates();
      expect(all.length).toBeGreaterThan(0);
    });

    it("each template has required fields", () => {
      for (const t of getAllTemplates()) {
        expect(t.id).toBeTruthy();
        expect(t.name).toBeTruthy();
        expect(t.category).toBeTruthy();
        expect(t.content).toBeTruthy();
      }
    });
  });

  describe("searchTemplates", () => {
    it("returns all templates for empty query", () => {
      expect(searchTemplates("")).toHaveLength(getAllTemplates().length);
      expect(searchTemplates("  ")).toHaveLength(getAllTemplates().length);
    });

    it("filters by keyword (case insensitive)", () => {
      const results = searchTemplates("PAPER");
      expect(results.length).toBeGreaterThan(0);
      // All results should mention paper in name, description, tags, etc.
    });

    it("supports multi-word search", () => {
      const results = searchTemplates("research paper");
      expect(results.length).toBeGreaterThan(0);
    });

    it("returns empty for nonsense query", () => {
      const results = searchTemplates("xyznonexistent123");
      expect(results).toHaveLength(0);
    });
  });

  describe("getTemplateById", () => {
    it("returns a template for a known id", () => {
      const t = getTemplateById("paper-standard");
      expect(t).toBeDefined();
      expect(t!.name).toBe("Research Paper");
    });

    it("returns undefined for unknown id", () => {
      expect(getTemplateById("nonexistent-id")).toBeUndefined();
    });
  });

  describe("getTemplatesByCategory", () => {
    it("returns only templates of the given category", () => {
      const academic = getTemplatesByCategory("academic");
      expect(academic.length).toBeGreaterThan(0);
      expect(academic.every((t) => t.category === "academic")).toBe(true);
    });

    it("returns templates for each category", () => {
      for (const cat of [
        "academic",
        "professional",
        "creative",
        "starter",
      ] as const) {
        expect(getTemplatesByCategory(cat).length).toBeGreaterThan(0);
      }
    });
  });

  describe("getTemplateSkeleton", () => {
    it("returns preamble + empty document body", () => {
      const t = getTemplateById("paper-standard")!;
      const skeleton = getTemplateSkeleton(t);
      expect(skeleton).toContain("\\documentclass");
      expect(skeleton).toContain("\\begin{document}");
      expect(skeleton).toContain("\\end{document}");
      expect(skeleton).toContain("\\mbox{}");
      // Should NOT contain the full body content from template
      expect(skeleton).not.toContain("\\maketitle");
    });

    it("returns full content if no \\begin{document} marker", () => {
      const fakeTemplate = {
        ...getTemplateById("paper-standard")!,
        content: "just some preamble without document begin",
      };
      expect(getTemplateSkeleton(fakeTemplate)).toBe(fakeTemplate.content);
    });
  });

  describe("LaTeX template escaping", () => {
    const contentOf = (id: string) => getTemplateById(id)!.content;

    it("uses single backslashes for TeX commands and escaped characters", () => {
      const paper = contentOf("paper-standard");
      expect(paper).toContain(String.raw`\citep{he2016deep}`);
      expect(paper).toContain(String.raw`(97.8\%)`);
      expect(paper).toContain(String.raw`$3 \times 3$`);
      expect(paper).toContain(String.raw`\begin{equation}`);
      expect(paper).not.toContain(String.raw`\\citep`);
      expect(paper).not.toContain(String.raw`97.8\\%`);

      expect(contentOf("presentation-beamer")).toContain(
        String.raw`\author[Chen \& Nakamura]{Dr.\ Wei Chen\inst{1} \and Prof.\ Yuki Nakamura\inst{2}}`,
      );
      expect(contentOf("presentation-beamer")).toContain(
        String.raw`\textbf{Avg.\ Time (s)} \\`,
      );
    });

    it("uses control spaces after abbreviations and copyright", () => {
      expect(contentOf("cv-modern")).toContain(
        String.raw`Dr.\ Alexandra Chen}\\[8pt]`,
      );
      expect(contentOf("cv-modern")).toContain(
        String.raw`\cventry{Ph.D.\ in Computer Science}`,
      );
      expect(contentOf("cv-modern")).toContain(
        String.raw`\textbf{A.\ Chen}, J.\ Smith, R.\ Patel.`,
      );
      expect(contentOf("letter-formal")).toContain(
        String.raw`Page \thepage\ of \pageref{LastPage}`,
      );
      expect(contentOf("letter-formal")).toContain(
        String.raw`Prof.\ Sarah M.\ Thompson\\`,
      );
      expect(contentOf("report-technical")).toContain(
        String.raw`1.0 & 2024-11-15 & M.\ Torres & Initial draft \\`,
      );
      expect(contentOf("newsletter")).toContain(
        String.raw`Editor: Prof.\ Maria Santos`,
      );
      expect(contentOf("newsletter")).toContain(
        String.raw`Dr.\ Marcus Chen (Ph.D.\ '18)`,
      );
      expect(contentOf("newsletter")).toContain(
        String.raw`co-taught by Profs.\ Liang and Hashimoto`,
      );
      expect(contentOf("book-standard")).toContain(
        String.raw`Prof.\ Daniel Hartmann}\\[0.3cm]`,
      );
      expect(contentOf("book-standard")).toContain(
        String.raw`Copyright \copyright\ 2025`,
      );
    });

    it("does not double TeX row breaks in tables and stat boxes", () => {
      const paperLines = contentOf("paper-standard").split("\n");
      expect(paperLines).toContain(
        String.raw`\textbf{Method} & \textbf{CIFAR-10} & \textbf{CIFAR-100} & \textbf{Params} & \textbf{Search Cost} & \textbf{Search}\\`,
      );
      expect(paperLines).toContain(
        String.raw`\textbf{Method} & \textbf{Top-1 (\%)} & \textbf{Top-5 (\%)} & \textbf{Params (M)} & \textbf{FLOPs (M)} \\`,
      );
      expect(paperLines).toContain(
        String.raw`NASNet-A        & 2.65 & 17.81 & 3.3 & 1800 & RL \\`,
      );

      const newsletterLines = contentOf("newsletter").split("\n");
      expect(newsletterLines).toContain(
        String.raw`  \node[statbox] at (0,0) {{\Large\bfseries\color{accent} 847}\\{\tiny Undergrad majors}};`,
      );
    });

    it("preserves intentional TeX line breaks", () => {
      expect(contentOf("paper-standard")).toContain(
        String.raw`Adaptive Neural Architecture Search\\via Gradient-Based Optimization`,
      );
      expect(contentOf("book-standard")).toContain(
        String.raw`To my students, past and present,\\who remind me every day why\\these ideas matter.`,
      );
      expect(contentOf("presentation-beamer")).toContain(
        String.raw`\textbf{\large Thank you! Questions?}\\[0.3cm]`,
      );
    });
  });
});
