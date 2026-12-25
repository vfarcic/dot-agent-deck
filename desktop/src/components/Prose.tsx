/** Text with its backticked spans as code and nothing else as markup: what the card catalog allows, and how the crate writes a command in a sentence. */
export function Prose({ text }: { text: string }) {
  const parts = text.split("`");
  return <>{parts.map((part, at) => (at % 2 === 1 && at < parts.length - 1 ? <code key={at}>{part}</code> : <span key={at}>{at % 2 === 1 ? `\`${part}` : part}</span>))}</>;
}
