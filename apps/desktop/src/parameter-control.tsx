import { useEffect, useRef, useState } from 'react';

export interface ParameterControlProps {
  name: string;
  label: string;
  value: number;
  unit: string;
  minimum: number | null;
  maximum: number | null;
  description: string;
  disabled: boolean;
  onCommit: (value: number) => void;
}

export function parameterSliderBounds(value: number, minimum: number | null, maximum: number | null): { min: number; max: number; step: number } {
  let min = minimum;
  let max = maximum;
  if (min === null || max === null || max <= min) {
    const abs = Math.abs(value);
    if (value > 0) {
      min = min ?? Math.max(0, roundStep(value * 0.25));
      max = max ?? roundStep(Math.max(value * 2.5, value + 10));
    } else if (value < 0) {
      min = min ?? roundStep(Math.min(value * 2.5, value - 10));
      max = max ?? Math.min(0, roundStep(value * 0.25));
    } else {
      min = min ?? 0;
      max = max ?? (abs > 0 ? roundStep(abs * 2) : 20);
    }
  }
  if (value < min) min = value;
  if (value > max) max = value;
  if (max <= min) max = min + 10;

  const span = max - min;
  const step = span <= 2 ? 0.05 : span <= 10 ? 0.1 : span <= 60 ? 0.5 : span <= 300 ? 1 : 5;
  return { min, max, step };
}

function roundStep(n: number): number {
  if (Math.abs(n) >= 10) return Math.round(n);
  return Math.round(n * 10) / 10;
}

/**
 * Explorer parameter row with a numeric input and an interactive range slider.
 * Dragging updates the numeric readout immediately; committing triggers a single
 * model rebuild on release (or Enter/blur in the number field).
 */
export function ParameterControl({
  name,
  label,
  value,
  unit,
  minimum,
  maximum,
  description,
  disabled,
  onCommit,
}: ParameterControlProps) {
  const [draft, setDraft] = useState<string>(String(value));
  const committedRef = useRef<number>(value);

  useEffect(() => {
    setDraft(String(value));
    committedRef.current = value;
  }, [value]);

  const numericDraft = Number(draft);
  const sliderValue = Number.isFinite(numericDraft) ? numericDraft : value;
  const { min, max, step } = parameterSliderBounds(value, minimum, maximum);

  function commit(next: number) {
    if (!Number.isFinite(next) || disabled) return;
    if (minimum !== null && next < minimum) next = minimum;
    if (maximum !== null && next > maximum) next = maximum;
    setDraft(String(next));
    if (next !== committedRef.current) {
      committedRef.current = next;
      onCommit(next);
    }
  }

  return (
    <div className="parameter parameter-with-slider">
      <div className="parameter-header">
        <label htmlFor={`parameter:${name}`} title={description}>
          {label}
        </label>
        <div className="parameter-value">
          <input
            id={`parameter:${name}`}
            type="number"
            value={draft}
            min={minimum ?? undefined}
            max={maximum ?? undefined}
            step="any"
            disabled={disabled}
            onChange={(e) => setDraft(e.target.value)}
            onBlur={() => {
              const parsed = Number(draft);
              if (Number.isFinite(parsed)) commit(parsed);
              else setDraft(String(value));
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter') e.currentTarget.blur();
              if (e.key === 'Escape') {
                setDraft(String(value));
                e.currentTarget.blur();
              }
            }}
          />
          {unit ? <small>{unit}</small> : null}
        </div>
      </div>
      <input
        type="range"
        className="parameter-slider"
        aria-label={`${label} slider`}
        min={min}
        max={max}
        step={step}
        value={Math.min(max, Math.max(min, sliderValue))}
        disabled={disabled}
        onChange={(e) => setDraft(e.target.value)}
        onPointerUp={(e) => commit(Number(e.currentTarget.value))}
        onKeyUp={(e) => {
          if (['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'].includes(e.key)) {
            commit(Number(e.currentTarget.value));
          }
        }}
      />
    </div>
  );
}
