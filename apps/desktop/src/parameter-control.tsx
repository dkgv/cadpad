import { useEffect, useRef, useState } from 'react';

export interface ParameterControlProps {
  name: string;
  label: string;
  /** Fuller accessible name for the inputs when the visible label relies on a heading. */
  ariaLabel?: string;
  value: number;
  unit: string;
  minimum: number | null;
  maximum: number | null;
  description: string;
  disabled: boolean;
  /** Optional expression binding (e.g. `width * 0.5`). Preserved unless explicitly replaced. */
  expression?: string | null;
  /** Optional snap increment for direct slider/handle edits. */
  snapStep?: number | null;
  /** Id of text that says what the parameter drives. */
  describedBy?: string;
  onPreview?: (value: number) => void;
  onCancelPreview?: () => void;
  onCommit: (value: number) => void;
  onCommitExpression?: (expression: string) => void;
}

/** Snap a numeric dimension to `step` while respecting optional bounds. */
export function snapDimension(value: number, step: number | null | undefined, minimum: number | null = null, maximum: number | null = null): number {
  let next = value;
  if (step && Number.isFinite(step) && step > 0) {
    next = Math.round(next / step) * step;
    next = Math.round(next * 1e6) / 1e6;
  }
  if (minimum !== null && next < minimum) next = minimum;
  if (maximum !== null && next > maximum) next = maximum;
  return next;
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
  ariaLabel,
  value,
  unit,
  minimum,
  maximum,
  description,
  disabled,
  expression,
  snapStep,
  describedBy,
  onPreview,
  onCancelPreview,
  onCommit,
  onCommitExpression,
}: ParameterControlProps) {
  const [draft, setDraft] = useState<string>(expression?.trim() ? expression : String(value));
  const committedRef = useRef<number>(value);
  const committedExprRef = useRef<string | null>(expression ?? null);

  useEffect(() => {
    setDraft(expression?.trim() ? expression : String(value));
    committedRef.current = value;
    committedExprRef.current = expression ?? null;
  }, [value, expression]);

  const numericDraft = Number(draft);
  const sliderValue = Number.isFinite(numericDraft) ? numericDraft : value;
  const { min, max, step } = parameterSliderBounds(value, minimum, maximum);
  const activeStep = snapStep && snapStep > 0 ? snapStep : step;

  function commit(next: number) {
    if (!Number.isFinite(next) || disabled) return;
    const snapped = snapDimension(next, snapStep, minimum, maximum);
    setDraft(String(snapped));
    if (snapped !== committedRef.current || committedExprRef.current !== null) {
      committedRef.current = snapped;
      committedExprRef.current = null;
      onCommit(snapped);
    }
  }

  function commitText(raw: string) {
    const trimmed = raw.trim();
    if (!trimmed) {
      setDraft(expression?.trim() ? expression : String(value));
      return;
    }
    const parsed = Number(trimmed);
    if (Number.isFinite(parsed)) {
      if (expression?.trim() && trimmed === expression.trim()) return;
      commit(parsed);
      return;
    }
    if (onCommitExpression && trimmed !== (committedExprRef.current ?? '')) {
      committedExprRef.current = trimmed;
      onCommitExpression(trimmed);
    } else if (!onCommitExpression) {
      setDraft(expression?.trim() ? expression : String(value));
    }
  }

  return (
    <div className="parameter parameter-with-slider">
      <div className="parameter-header">
        <label htmlFor={`parameter:${name}`} title={description}>
          {label}
          {expression?.trim() ? <span className="parameter-expr-badge" title={`Expression: ${expression}`}>fx</span> : null}
        </label>
        <div className="parameter-value">
          <input
            id={`parameter:${name}`}
            aria-label={ariaLabel}
            aria-describedby={describedBy}
            type={onCommitExpression ? 'text' : 'number'}
            value={draft}
            min={minimum ?? undefined}
            max={maximum ?? undefined}
            step="any"
            disabled={disabled}
            onChange={(e) => {
              const nextRaw = e.target.value;
              setDraft(nextRaw);
              const parsed = Number(nextRaw);
              if (Number.isFinite(parsed)) {
                onPreview?.(snapDimension(parsed, snapStep, minimum, maximum));
              }
            }}
            onBlur={() => commitText(draft)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') e.currentTarget.blur();
              if (e.key === 'Escape') {
                setDraft(expression?.trim() ? expression : String(value));
                onCancelPreview?.();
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
        aria-label={`${ariaLabel ?? label} slider`}
        aria-describedby={describedBy}
        min={min}
        max={max}
        step={activeStep}
        value={Math.min(max, Math.max(min, sliderValue))}
        disabled={disabled}
        onChange={(e) => {
          const snapped = snapDimension(Number(e.target.value), snapStep, minimum, maximum);
          setDraft(String(snapped));
          onPreview?.(snapped);
        }}
        onPointerUp={(e) => commit(Number(e.currentTarget.value))}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            setDraft(expression?.trim() ? expression : String(value));
            onCancelPreview?.();
            e.currentTarget.blur();
          }
        }}
        onKeyUp={(e) => {
          if (['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'].includes(e.key)) {
            commit(Number(e.currentTarget.value));
          }
        }}
      />
    </div>
  );
}
