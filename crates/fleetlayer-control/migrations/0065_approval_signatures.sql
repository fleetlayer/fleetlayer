-- An approver device's own decision: its key and its signature over the decision bytes, kept with the request so the
-- sign-in service can check a person approved it without taking the control plane's word (OpenBao's ask-each-time).
ALTER TABLE approvals ADD COLUMN decision_key TEXT;
ALTER TABLE approvals ADD COLUMN decision_sig TEXT;
