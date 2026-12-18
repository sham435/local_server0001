#!/bin/bash
# Migrate heavy models from internal to external SSD
# Safe: stops services, moves files, creates symlinks, restarts services

set -e

EXTERNAL="/Volumes/Extreme SSD"
MODEL_DIR="$EXTERNAL/local-server-models"
INTERNAL_MODELS="/Users/sham4/local-server/bonsai227b/models"
HF_CACHE="/Users/sham4/.cache/huggingface/hub"
QWEN_DIR="$HF_CACHE/models--unsloth--Qwen4-35B-A3B-GGUF"

echo "=== Model Migration to External SSD ==="
echo ""
echo "External SSD: $EXTERNAL"
echo "Target model dir: $MODEL_DIR"
echo ""

# Check external SSD exists
if [ ! -d "$EXTERNAL" ]; then
    echo "❌ External SSD not found at $EXTERNAL"
    echo "   Please connect your Extreme SSD and try again."
    exit 1
fi

# Check space on external SSD
AVAILABLE=$(df -h "$EXTERNAL" | tail -1 | awk '{print $4}')
echo "✅ External SSD connected"
echo "   Available space: $AVAILABLE"
echo ""

# Create model directory on external SSD
mkdir -p "$MODEL_DIR"
echo "✅ Created $MODEL_DIR"
echo ""

# --- Step 1: Stop services that use models ---
echo "=== Step 1: Stopping services ==="
echo "Stopping llama-server instances..."
# Stop any running llama-server processes (graceful)
pkill -f "llama-server.*bonsai227b" 2>/dev/null || true
pkill -f "llama-server.*Qwen4" 2>/dev/null || true
sleep 2
echo "✅ Services stopped"
echo ""

# --- Step 2: Move Bonsai models ---
echo "=== Step 2: Moving Bonsai models ==="
if [ -d "$INTERNAL_MODELS" ]; then
    SIZE=$(du -sh "$INTERNAL_MODELS" | cut -f1)
    echo "Moving $SIZE from internal to external..."
    mv "$INTERNAL_MODELS" "$MODEL_DIR/bonsai227b-models"
    echo "✅ Bonsai models moved"
    
    # Create symlink so existing paths still work
    ln -s "$MODEL_DIR/bonsai227b-models" "$INTERNAL_MODELS"
    echo "✅ Symlink created: $INTERNAL_MODELS → $MODEL_DIR/bonsai227b-models"
else
    echo "⚠️  Bonsai models not found at $INTERNAL_MODELS (may already be moved)"
fi
echo ""

# --- Step 3: Move Qwen4-35B (HuggingFace cache) ---
echo "=== Step 3: Moving Qwen4-35B (23 GB) ==="
if [ -d "$QWEN_DIR" ]; then
    SIZE=$(du -sh "$QWEN_DIR" | cut -f1)
    echo "Moving $SIZE from internal to external..."
    mv "$QWEN_DIR" "$MODEL_DIR/Qwen4-35B-GGUF"
    echo "✅ Qwen4-35B moved"
    
    # Create symlink so HuggingFace still finds it
    ln -s "$MODEL_DIR/Qwen4-35B-GGUF" "$QWEN_DIR"
    echo "✅ Symlink created: $QWEN_DIR → $MODEL_DIR/Qwen4-35B-GGUF"
else
    echo "⚠️  Qwen4-35B not found at $QWEN_DIR (may already be moved)"
fi
echo ""

# --- Step 4: Verify ---
echo "=== Step 4: Verification ==="
echo "Internal disk space:"
df -h / | tail -1
echo ""
echo "External SSD model directory:"
du -sh "$MODEL_DIR" 2>/dev/null || echo "  (empty or not found)"
echo ""
echo "Symlinks:"
ls -la "$INTERNAL_MODELS" 2>/dev/null | grep "^l" || echo "  (no symlink found)"
ls -la "$QWEN_DIR" 2>/dev/null | grep "^l" || echo "  (no symlink found)"
echo ""

# --- Step 5: Restart services ---
echo "=== Step 5: Restarting services ==="
echo "Restarting LSMS app..."
pkill -f "Local Server Management Studio" 2>/dev/null || true
sleep 1
open "/Applications/Local Server Management Studio.app"
sleep 3
echo "✅ LSMS app restarted"
echo ""

echo "=== Migration Complete ==="
echo ""
echo "Summary:"
echo "  ✅ Bonsai models moved to external SSD"
echo "  ✅ Qwen4-35B (23 GB) moved to external SSD"
echo "  ✅ Symlinks created (existing paths still work)"
echo "  ✅ Internal disk space freed"
echo ""
echo "⚠️  IMPORTANT: Keep your external SSD connected when running models!"
echo "   If disconnected, llama-server will fail to load models."
echo ""
