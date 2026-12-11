import DOMPurify from "dompurify";
import { marked } from "marked";
import { createMemo } from "solid-js";

export default function Markdown(props: { text: string }) {
  const html = createMemo(() => DOMPurify.sanitize(marked.parse(props.text, { async: false }), {
    FORBID_TAGS: ["a", "img", "form", "input", "button", "iframe", "style", "video", "audio"],
    FORBID_ATTR: ["style"],
  }));
  return <div class="markdown" innerHTML={html()} />;
}
