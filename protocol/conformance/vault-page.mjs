// The Vault's page has each bot once (`bots`). As the app does, this puts them in where a form says
// it offers them: a field each in an item's form (`rest`), and an add sheet's picks (`many.all`).
export function withBots(page) {
  if (!page?.bots) return page;
  const whole = value => {
    if (Array.isArray(value)) return value.map(whole);
    if (!value || typeof value !== "object") return value;
    const said = Object.fromEntries(Object.entries(value).map(([key, each]) => [key, whole(each)]));
    if (said.many?.all) {
      const { all: _, ...many } = said.many;
      said.many = { ...many, choices: [...page.bots].sort((a, b) => many.value.includes(b.id) - many.value.includes(a.id)) };
    }
    if (said.rest && said.fields) {
      const { here, ...offered } = said.rest;
      const has = new Map(said.fields.map(field => [field.id, field]));
      const bots = page.bots.filter(bot => has.has(`bot-${bot.id}`) || !(here && bot.elsewhere)).map(bot => has.get(`bot-${bot.id}`)
        ?? { id: `bot-${bot.id}`, title: bot.title, kind: "choice", ...offered, ...(bot.place && { line: bot.place }), ...(bot.face && { face: bot.face }) });
      said.fields = [...bots, ...said.fields.filter(field => !bots.includes(field))];
      delete said.rest;
    }
    return said;
  };
  return { ...page, groups: whole(page.groups) };
}
