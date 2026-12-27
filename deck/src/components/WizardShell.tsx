import React, { useEffect } from "react";
import { Check, ChevronLeft, ChevronRight, X } from "lucide-react";

export interface WizardStepDef {
  id: string;
  label: string;
  description?: string;
}

interface WizardShellProps {
  title: string;
  subtitle?: string;
  steps: WizardStepDef[];
  activeStep: number;
  onStepChange: (index: number) => void;
  onClose: () => void;
  onFinish?: () => void;
  canProceed?: boolean;
  busy?: boolean;
  finishLabel?: string;
  error?: string | null;
  children: React.ReactNode;
  testId?: string;
}

export function WizardShell({
  title,
  subtitle,
  steps,
  activeStep,
  onStepChange,
  onClose,
  onFinish,
  canProceed = true,
  busy = false,
  finishLabel = "Finish",
  error,
  children,
  testId = "wizard-shell",
}: WizardShellProps) {
  const isFirst = activeStep <= 0;
  const isLast = activeStep >= steps.length - 1;

  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        ev.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [onClose]);

  return (
    <div className="wizard-overlay" data-testid={testId} role="dialog" aria-modal="true" aria-label={title}>
      <div className="wizard-modal" style={{ maxWidth: 680, width: "92%" }}>
        <div className="wizard-header">
          <div>
            <h2 className="wizard-title">{title}</h2>
            {subtitle ? <div className="wizard-subtitle">{subtitle}</div> : null}
          </div>
          <button
            type="button"
            className="ws-icon-btn"
            data-testid={`${testId}-close`}
            onClick={onClose}
            aria-label={`Close ${title}`}
          >
            <X size={16} />
          </button>
        </div>

        {/* Step Indicator */}
        <div className="wizard-stepper" role="tablist" aria-label="Wizard steps">
          {steps.map((step, idx) => {
            const done = idx < activeStep;
            const current = idx === activeStep;
            return (
              <button
                key={step.id}
                type="button"
                role="tab"
                aria-selected={current}
                data-testid={`${testId}-step-${idx}`}
                className={`wizard-step-pill${current ? " active" : ""}${done ? " done" : ""}`}
                onClick={() => {
                  if (idx <= activeStep) onStepChange(idx);
                }}
                disabled={idx > activeStep}
              >
                <span className="wizard-step-num">
                  {done ? <Check size={11} /> : idx + 1}
                </span>
                <span>{step.label}</span>
              </button>
            );
          })}
        </div>

        {error ? (
          <div className="settings-banner err" style={{ margin: "10px 0" }} data-testid={`${testId}-error`}>
            {error}
          </div>
        ) : null}

        <div className="wizard-body" style={{ minHeight: 200 }}>
          {children}
        </div>

        <div className="wizard-footer">
          <button
            type="button"
            className="hud-btn"
            data-testid={`${testId}-cancel`}
            onClick={onClose}
            disabled={busy}
          >
            Cancel
          </button>
          <div style={{ display: "flex", gap: 8 }}>
            {!isFirst ? (
              <button
                type="button"
                className="hud-btn"
                data-testid={`${testId}-back`}
                onClick={() => onStepChange(activeStep - 1)}
                disabled={busy}
              >
                <ChevronLeft size={13} /> Back
              </button>
            ) : null}
            {isLast ? (
              <button
                type="button"
                className="hud-btn primary"
                data-testid={`${testId}-finish`}
                onClick={() => onFinish?.()}
                disabled={!canProceed || busy}
              >
                {busy ? "Saving…" : finishLabel}
              </button>
            ) : (
              <button
                type="button"
                className="hud-btn primary"
                data-testid={`${testId}-next`}
                onClick={() => onStepChange(activeStep + 1)}
                disabled={!canProceed || busy}
              >
                Next <ChevronRight size={13} />
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

