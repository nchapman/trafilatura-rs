# Trafilatura for .NET

Extract readable content, comments, and metadata from web pages.

A high-performance Rust-based implementation with native bindings for .NET. See [trafilatura-rs](https://github.com/nchapman/trafilatura-rs) on GitHub.

## Installation

```bash
dotnet add package Trafilatura
```

## Quick Start

```csharp
using Trafilatura;

var html = "<html>...</html>";

var result = Extractor.ExtractSimple(html);
Console.WriteLine(result.ContentText);       // Main article text
Console.WriteLine(result.Metadata.Title);    // Page title
```

## API Reference

### Functions

| Function | Description |
|----------|-------------|
| `Extractor.ExtractSimple(html)` | Extract with default options. Throws on failure. |
| `Extractor.Extract(html, options)` | Extract with custom options. Throws on failure. |
| `Extractor.DefaultOptions()` | Returns default `ExtractionOptions`. |
| `Extractor.DefaultConfig()` | Returns default `ExtractionConfig`. |
| `Extractor.CreateReadableDocument(result)` | Wraps an `ExtractResult` in a self-contained HTML document. |

### Extraction with Options

```csharp
var opts = Extractor.DefaultOptions() with {
    // Include links and images in HTML output
    IncludeLinks = true,
    IncludeImages = true,

    // Extraction strategy
    Focus = ExtractionFocus.FavorRecall,       // Extract more (may include noise)
    // Focus = ExtractionFocus.FavorPrecision,  // Extract less but higher quality
    // Focus = ExtractionFocus.Balanced,         // Default

    // Enable readability fallback for difficult pages
    EnableFallback = true,

    // Filter by language (ISO 639-1 code)
    TargetLanguage = "en",

    // Provide the source URL (improves metadata extraction)
    OriginalUrl = "https://example.com/article",

    // Remove specific elements before extraction
    PruneSelector = "aside, .sidebar, .ad",

    // Control comment extraction
    ExcludeComments = true,
    ExcludeTables = true,

    // Date extraction
    HtmlDateMode = HtmlDateMode.Extensive,  // Automatic, Fast, Extensive, Disabled
    HtmlDateOverride = "2024-01-15",        // ISO-8601 format (YYYY-MM-DD)

    // Deduplication
    Deduplicate = true,

    // Require title + date + author or skip the page
    RequireEssentialMetadata = true,

    // Limit DOM size (prevents slow extraction on huge pages)
    MaxTreeSize = 50000L,
};
var result = Extractor.Extract(html, opts);
```

### Result Structure

```csharp
var result = Extractor.ExtractSimple(html);

// Content
result.ContentText       // Plain text of the main article
result.ContentHtml       // Cleaned HTML of the main article
result.CommentsText      // Plain text of user comments
result.CommentsHtml      // Cleaned HTML of user comments

// Metadata
result.Metadata.Title        // Page title
result.Metadata.Author       // Author name
result.Metadata.Date         // Publication date (YYYY-MM-DD string, or null)
result.Metadata.Url          // Canonical URL
result.Metadata.Hostname     // Domain name
result.Metadata.Description  // Meta description
result.Metadata.Sitename     // Site name
result.Metadata.Categories   // string[]
result.Metadata.Tags         // string[]
result.Metadata.Language     // Detected language
result.Metadata.Image        // Featured image URL
result.Metadata.License      // Content license
result.Metadata.PageType     // Page type (e.g. "article")
```

### Readable Document

Wrap an extraction result in a self-contained HTML page:

```csharp
var result = Extractor.ExtractSimple(html);
var doc = Extractor.CreateReadableDocument(result);
// Returns a full HTML document with the extracted content
```

### Error Handling

All extraction functions throw `TrafilaturaException`:

```csharp
try {
    var result = Extractor.ExtractSimple(html);
} catch (TrafilaturaException.ParseException e) {
    // Invalid HTML or URL
} catch (TrafilaturaException.InsufficientContent e) {
    // Not enough content found
} catch (TrafilaturaException.LanguageMismatch e) {
    // Content language doesn't match TargetLanguage
} catch (TrafilaturaException.DuplicateContent e) {
    // Content was flagged as duplicate (when Deduplicate is on)
} catch (TrafilaturaException.MissingMetadata e) {
    // Required metadata not found (when RequireEssentialMetadata is on)
} catch (TrafilaturaException.TreeTooLarge e) {
    // DOM exceeded MaxTreeSize limit
} catch (TrafilaturaException e) {
    Console.WriteLine($"Extraction failed: {e.Message}");
}
```

### Advanced Config

Fine-tune minimum content thresholds:

```csharp
var opts = Extractor.DefaultOptions() with {
    Config = Extractor.DefaultConfig() with {
        MinExtractedSize = 250,          // Min characters for main content (default: 250)
        MinExtractedCommentSize = 1,     // Min characters for comments (default: 1)
        MinOutputSize = 1,               // Min output characters (default: 1)
        MinOutputCommentSize = 1         // Min output comment characters (default: 1)
    }
};
```

## Supported Platforms

| Runtime         | Architecture |
|-----------------|-------------|
| Windows         | x64, arm64  |
| Linux (glibc)   | x64, arm64  |
| macOS           | x64, arm64  |

## License

Apache-2.0
