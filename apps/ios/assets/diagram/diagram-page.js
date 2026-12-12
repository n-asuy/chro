// Draws one diagram at a time on the stage, where the app takes it as a vector page.
(() => {
  const stage = document.getElementById("stage");
  const font = Promise.allSettled(
    [400, 700].map((weight) =>
      document.fonts.load(`${weight} 16px InterVariable`),
    ),
  );
  let theme = null;
  let count = 0;

  /** Removes the diagram, and what the library leaves in the body when it fails. */
  window.clearDiagram = () => {
    stage.replaceChildren();
    for (const element of [...document.body.children]) {
      if (element !== stage && element.localName !== "script") element.remove();
    }
  };

  window.renderDiagram = async (source, nextTheme, maximumSide) => {
    await font;
    window.clearDiagram();
    if (theme !== nextTheme) {
      mermaid.initialize({
        startOnLoad: false,
        theme: nextTheme,
        securityLevel: "strict",
        fontFamily: "inherit",
      });
      theme = nextTheme;
    }
    try {
      if (!(await mermaid.parse(source, { suppressErrors: true })))
        return { invalid: "" };
      count += 1;
      stage.innerHTML = (await mermaid.render(`diagram-${count}`, source)).svg;
    } catch (error) {
      return { invalid: error instanceof Error ? error.message : "" };
    }
    const svg = stage.firstElementChild;
    const box = svg.viewBox?.baseVal;
    const measured = svg.getBoundingClientRect();
    const natural = box?.width > 0 && box?.height > 0 ? box : measured;
    const scale = Math.min(
      1,
      maximumSide / Math.max(natural.width, natural.height),
    );
    const width = Math.ceil(natural.width * scale);
    const height = Math.ceil(natural.height * scale);
    svg.style.maxWidth = "none";
    svg.style.width = `${width}px`;
    svg.style.height = `${height}px`;
    const title = svg.querySelector(":scope > title")?.textContent ?? "";
    return { width, height, title };
  };
})();
