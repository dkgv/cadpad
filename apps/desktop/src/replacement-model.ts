/** A source-index model file, keyed so an STL and a Python builder stay distinct. */
export type ModelFile = {path: string; builders: {id: string; available: boolean; kind?: string}[]};

export function modelFileKey(entry: string, builder: string) {
  return `${entry}\0${builder}`;
}

export function modelFileKeys(files: ModelFile[]) {
  const keys = new Set<string>();
  for (const file of files) {
    for (const builder of file.builders) {
      if (builder.available && builder.kind === 'model_file') keys.add(modelFileKey(file.path, builder.id));
    }
  }
  return keys;
}

export function splitModelKey(key: string) {
  const split = key.indexOf('\0');
  return {entry: key.slice(0, split), builder: key.slice(split + 1)};
}

/**
 * The model file an assistant turn added that the canvas should switch to.
 * One new mesh opens. A rename of the open file plus one other new mesh opens
 * the other mesh, because the tab follows the rename and would keep showing
 * the old geometry. An in-place edit of the open file stays put.
 * Returns null when the choice is ambiguous or the canvas is already there.
 */
export function replacementModel(before: ReadonlySet<string>, after: ReadonlySet<string>, focused: string, startedFocus: string, focusedEditedInPlace: boolean) {
  const added = [...after].filter(key => !before.has(key)).sort();
  const removed = [...before].filter(key => !after.has(key));
  // The user opened a file that was already in the project. Leave their choice.
  if (startedFocus && focused && focused !== startedFocus && before.has(focused)) return null;
  if (focusedEditedInPlace && focused === startedFocus && !(focused && removed.includes(focused))) return null;
  if (added.length === 1 && added[0] !== focused) return added[0];
  if (removed.length === 1 && added.length === 2 && focused && added.includes(focused)) return added.find(key => key !== focused) ?? null;
  return null;
}
