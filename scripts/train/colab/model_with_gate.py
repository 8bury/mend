"""A T5 style correction model with a binary edit gate on the encoder.

Mend pays for two kinds of mistake differently. A suggestion on a sentence that
was already correct is annoying, and running the decoder at all costs latency.
So the model carries a second, very small head next to the language model: it
reads the encoder states and answers one question, does this sentence need an
edit at all. A score below the threshold lets the app skip the decoder and
return the sentence untouched, which removes both the latency and the false
positive at once.

The head is trained jointly with the language model (`gate_loss_weight`) and
survives the DPO stage, which would otherwise teach the decoder alone and let
the gate drift away from the new behaviour.

Everything here needs torch and transformers. Pure helpers live in
`colab_common.py` so the unit tests can run without either.
"""

from __future__ import annotations

from pathlib import Path

import torch
from torch import nn
from torch.nn import functional as F
from transformers import AutoModelForSeq2SeqLM
from transformers.modeling_outputs import BaseModelOutput

DEFAULT_GATE_LOSS_WEIGHT = 0.5
GATE_FILE = "edit_gate.pt"
GATE_HIDDEN = 256


def masked_mean_pool(
    hidden_states: torch.Tensor, attention_mask: torch.Tensor
) -> torch.Tensor:
    """Average the encoder states over the real tokens, ignoring padding."""

    mask = attention_mask.to(dtype=hidden_states.dtype).unsqueeze(-1)
    total = (hidden_states * mask).sum(dim=1)
    counts = mask.sum(dim=1).clamp(min=1.0)
    return total / counts


def masked_max_pool(
    hidden_states: torch.Tensor, attention_mask: torch.Tensor
) -> torch.Tensor:
    """Max over real token states so a single wrong word spikes the gate."""

    mask = attention_mask.to(dtype=hidden_states.dtype).unsqueeze(-1)
    masked = hidden_states + (1.0 - mask) * (-1e4)
    return masked.max(dim=1).values


def pool_encoder_states(
    hidden_states: torch.Tensor, attention_mask: torch.Tensor
) -> torch.Tensor:
    """Concatenate masked mean and max pool (`[batch, 2 * d_model]`)."""

    mean = masked_mean_pool(hidden_states, attention_mask)
    peak = masked_max_pool(hidden_states, attention_mask)
    return torch.cat([mean, peak], dim=-1)


def build_edit_gate(width: int, hidden: int = GATE_HIDDEN) -> nn.Module:
    """Two layer MLP with LayerNorm over mean+max pooled encoder states."""

    return nn.Sequential(
        nn.LayerNorm(width * 2),
        nn.Linear(width * 2, hidden),
        nn.GELU(),
        nn.Linear(hidden, 1),
    )


def gate_probabilities(logits: torch.Tensor) -> torch.Tensor:
    """Turn the raw gate scores into the probability that an edit is needed."""

    return torch.sigmoid(logits.float())


def freeze(model: nn.Module) -> nn.Module:
    """Stop a reference copy from accumulating gradients."""

    for parameter in model.parameters():
        parameter.requires_grad_(False)
    model.eval()
    return model


class T5WithEditGate(nn.Module):
    """`AutoModelForSeq2SeqLM` plus a one layer gate on the mean pooled encoder.

    The wrapper keeps the Hugging Face model in `base_model`, so the tokenizer,
    the generation config and `save_pretrained` behave exactly as they do for a
    plain T5. Only the gate is extra, and it is stored separately in
    `edit_gate.pt` so the checkpoint stays loadable by any T5 tool.
    """

    def __init__(
        self,
        base_model: nn.Module,
        gate_loss_weight: float = DEFAULT_GATE_LOSS_WEIGHT,
        legacy_linear_gate: bool = False,
    ) -> None:
        super().__init__()
        self.base_model = base_model
        width = int(base_model.config.d_model)
        self.legacy_linear_gate = bool(legacy_linear_gate)
        if self.legacy_linear_gate:
            self.edit_gate: nn.Module = nn.Linear(width, 1)
        else:
            self.edit_gate = build_edit_gate(width)
        self.gate_loss_weight = float(gate_loss_weight)

    @property
    def config(self):
        return self.base_model.config

    @property
    def device(self) -> torch.device:
        return next(self.base_model.parameters()).device

    @property
    def encoder(self) -> nn.Module:
        return self.base_model.encoder

    def generate(self, *args, **kwargs):
        """Delegate greedy or sampled generation to the underlying T5."""

        return self.base_model.generate(*args, **kwargs)

    def score_encoder_states(
        self, hidden_states: torch.Tensor, attention_mask: torch.Tensor
    ) -> torch.Tensor:
        """Compute the edit gate logit from float32 encoder hidden states."""

        hidden = hidden_states.float()
        if self.legacy_linear_gate:
            pooled = masked_mean_pool(hidden, attention_mask)
        else:
            pooled = pool_encoder_states(hidden, attention_mask)
        return self.edit_gate(pooled).squeeze(-1)

    def gate_logits(
        self, input_ids: torch.Tensor, attention_mask: torch.Tensor
    ) -> torch.Tensor:
        """Run the encoder and score the pooled states, without the decoder."""

        encoded = self.base_model.encoder(
            input_ids=input_ids,
            attention_mask=attention_mask,
            return_dict=True,
        )
        return self.score_encoder_states(encoded.last_hidden_state, attention_mask)

    def forward(
        self,
        input_ids: torch.Tensor,
        attention_mask: torch.Tensor,
        labels: torch.Tensor | None = None,
        needs_edit: torch.Tensor | None = None,
        decoder_attention_mask: torch.Tensor | None = None,
    ) -> dict:
        """Encoder, gate, decoder, and the combined loss when labels are given.

        The encoder runs once and its states are handed to the decoder through
        `encoder_outputs`, so the gate costs one tiny head rather than a
        second encoder pass. Pooling always happens in float32.
        """

        encoded = self.base_model.encoder(
            input_ids=input_ids,
            attention_mask=attention_mask,
            return_dict=True,
        )
        hidden = encoded.last_hidden_state.float()
        needs_edit_logit = self.score_encoder_states(hidden, attention_mask)

        outputs = self.base_model(
            encoder_outputs=BaseModelOutput(last_hidden_state=hidden),
            attention_mask=attention_mask,
            labels=labels,
            decoder_attention_mask=decoder_attention_mask,
            return_dict=True,
        )
        lm_loss = outputs.loss
        gate_loss = None
        loss = lm_loss
        if needs_edit is not None:
            gate_loss = F.binary_cross_entropy_with_logits(
                needs_edit_logit, needs_edit.float()
            )
            weighted = gate_loss * self.gate_loss_weight
            loss = weighted if lm_loss is None else lm_loss + weighted
        return {
            "loss": loss,
            "lm_loss": lm_loss,
            "gate_loss": gate_loss,
            "logits": outputs.logits,
            "needs_edit_logit": needs_edit_logit,
        }

    def save_pretrained(self, out_dir: Path | str) -> Path:
        """Write a float32 T5 checkpoint plus `edit_gate.pt`."""

        directory = Path(out_dir)
        directory.mkdir(parents=True, exist_ok=True)
        self.base_model.to(dtype=torch.float32)
        self.base_model.save_pretrained(directory, safe_serialization=True)
        torch.save(self.edit_gate.state_dict(), directory / GATE_FILE)
        (directory / "gate_loss_weight.txt").write_text(
            f"{self.gate_loss_weight}\n", encoding="utf-8"
        )
        return directory

    @classmethod
    def from_pretrained(
        cls,
        source: Path | str,
        gate_loss_weight: float | None = None,
        **kwargs,
    ) -> "T5WithEditGate":
        """Load a directory written by `save_pretrained`.

        A plain T5 checkpoint without `edit_gate.pt` also loads, with a freshly
        initialised gate, which is what the SFT script needs when it starts from
        a public model.
        """

        directory = Path(source)
        weight_file = directory / "gate_loss_weight.txt"
        if gate_loss_weight is None:
            if weight_file.is_file():
                try:
                    gate_loss_weight = float(
                        weight_file.read_text(encoding="utf-8").strip()
                    )
                except ValueError:
                    gate_loss_weight = DEFAULT_GATE_LOSS_WEIGHT
            else:
                gate_loss_weight = DEFAULT_GATE_LOSS_WEIGHT
        base = AutoModelForSeq2SeqLM.from_pretrained(str(directory), **kwargs)
        base = base.to(dtype=torch.float32)
        gate_file = directory / GATE_FILE
        state = None
        legacy_linear = False
        if gate_file.is_file():
            state = torch.load(gate_file, map_location="cpu", weights_only=True)
            legacy_linear = set(state.keys()) == {"weight", "bias"}
        model = cls(base, gate_loss_weight, legacy_linear_gate=legacy_linear)
        if state is not None:
            model.edit_gate.load_state_dict(state)
        return model
