import { Highlight, Prism } from "prism-react-renderer";

type Props = { text: string; language: string; start?: number; line?: number };

// Render tokens as text nodes, using the same semantic colors as the rest of the pane.
export default function Syntax({ text, language, start, line }: Props) {
  const key = language.toLowerCase();
  const grammar =
    Object.hasOwn(Prism.languages, key) && typeof Prism.languages[key] === "object" ? key : "text";
  return (
    <code>
      <Highlight code={text} language={grammar}>
        {({ tokens }) =>
          tokens.map((row, i) => {
            const number = start === undefined ? undefined : start + i;
            return (
              <span
                key={i}
                className={number !== undefined && number === line ? "source-line highlight" : "source-line"}
              >
                {number !== undefined && <span className="line-no">{number}</span>}
                {row.map((token, j) => (
                  <span key={j} className={"token " + token.types.join(" ")}>
                    {token.empty ? "" : token.content}
                  </span>
                ))}
                {i < tokens.length - 1 ? "\n" : ""}
              </span>
            );
          })
        }
      </Highlight>
    </code>
  );
}
