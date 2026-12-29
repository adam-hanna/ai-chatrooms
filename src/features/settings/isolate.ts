// A name of the core in the text of an `option` element, which can hold no
// `bdi` element: FSI and PDI isolate its direction (design-m3 13.5).

/** The text with its direction isolated (U+2068 FIRST STRONG ISOLATE, U+2069 POP DIRECTIONAL ISOLATE). */
export function isolated(text: string): string {
  return `⁨${text}⁩`;
}
