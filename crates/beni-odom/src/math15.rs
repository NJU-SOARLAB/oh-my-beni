//! Zero-dependency, stack-allocated 15x15 ESKF linear algebra & Joseph-form Kalman updates.

pub const N: usize = 15;
pub type Mat15 = [[f64; N]; N];
pub type Vec15 = [f64; N];

pub fn eye15() -> Mat15 {
    let mut m = [[0.0; N]; N];
    for i in 0..N {
        m[i][i] = 1.0;
    }
    m
}

pub fn diag15(d: [f64; N]) -> Mat15 {
    let mut m = [[0.0; N]; N];
    for i in 0..N {
        m[i][i] = d[i];
    }
    m
}

pub fn set_block3(m: &mut Mat15, row0: usize, col0: usize, blk: &[[f64; 3]; 3]) {
    for r in 0..3 {
        for c in 0..3 {
            m[row0 + r][col0 + c] = blk[r][c];
        }
    }
}

pub fn symmetrize15(p: &mut Mat15) {
    for i in 0..N {
        for j in (i + 1)..N {
            let v = 0.5 * (p[i][j] + p[j][i]);
            p[i][j] = v;
            p[j][i] = v;
        }
        if p[i][i] < 1e-12 {
            p[i][i] = 1e-12;
        }
    }
}

/// Compute `F * P * F^T + diag(q_diag)` with guaranteed symmetry.
pub fn propagate_cov15(f: &Mat15, p: &Mat15, q_diag: &[f64; N]) -> Mat15 {
    let mut fp = [[0.0; N]; N];
    for i in 0..N {
        for k in 0..N {
            let fik = f[i][k];
            if fik == 0.0 {
                continue;
            }
            for j in 0..N {
                fp[i][j] += fik * p[k][j];
            }
        }
    }
    let mut out = [[0.0; N]; N];
    for i in 0..N {
        for j in i..N {
            let mut sum = 0.0;
            for k in 0..N {
                sum += fp[i][k] * f[j][k];
            }
            if i == j {
                sum += q_diag[i];
            }
            out[i][j] = sum;
            out[j][i] = sum;
        }
    }
    symmetrize15(&mut out);
    out
}

/// Exact cofactor inverse of a symmetric 3x3 matrix; returns `None` if singular.
pub fn inv_3x3(m: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let c00 = m[1][1] * m[2][2] - m[1][2] * m[2][1];
    let c01 = -(m[1][0] * m[2][2] - m[1][2] * m[2][0]);
    let c02 = m[1][0] * m[2][1] - m[1][1] * m[2][0];
    let det = m[0][0] * c00 + m[0][1] * c01 + m[0][2] * c02;
    if !det.is_finite() || det.abs() < 1e-18 {
        return None;
    }
    let inv_d = 1.0 / det;
    let c10 = -(m[0][1] * m[2][2] - m[0][2] * m[2][1]);
    let c11 = m[0][0] * m[2][2] - m[0][2] * m[2][0];
    let c12 = -(m[0][0] * m[2][1] - m[0][1] * m[2][0]);
    let c20 = m[0][1] * m[1][2] - m[0][2] * m[1][1];
    let c21 = -(m[0][0] * m[1][2] - m[0][2] * m[1][0]);
    let c22 = m[0][0] * m[1][1] - m[0][1] * m[1][0];
    Some([
        [c00 * inv_d, c10 * inv_d, c20 * inv_d],
        [c01 * inv_d, c11 * inv_d, c21 * inv_d],
        [c02 * inv_d, c12 * inv_d, c22 * inv_d],
    ])
}

/// Compute 3D innovation covariance `S = H P H^T + diag(r_diag)` and Mahalanobis squared distance `y^T S^-1 y`.
pub fn innovation_3d(
    p: &Mat15,
    h: &[[f64; N]; 3],
    y: [f64; 3],
    r_diag: [f64; 3],
) -> Option<([[f64; 3]; 3], [[f64; 3]; 3], f64)> {
    let mut ph_t = [[0.0; 3]; N];
    for i in 0..N {
        for m in 0..3 {
            let mut s = 0.0;
            for k in 0..N {
                if h[m][k] != 0.0 {
                    s += p[i][k] * h[m][k];
                }
            }
            ph_t[i][m] = s;
        }
    }
    let mut s_mat = [[0.0; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            let mut acc = 0.0;
            for k in 0..N {
                if h[r][k] != 0.0 {
                    acc += h[r][k] * ph_t[k][c];
                }
            }
            if r == c {
                acc += r_diag[r];
            }
            s_mat[r][c] = acc;
        }
    }
    let s_inv = inv_3x3(&s_mat)?;
    let mut sy = [0.0; 3];
    for r in 0..3 {
        sy[r] = s_inv[r][0] * y[0] + s_inv[r][1] * y[1] + s_inv[r][2] * y[2];
    }
    let d2 = (y[0] * sy[0] + y[1] * sy[1] + y[2] * sy[2]).max(0.0);
    Some((s_mat, s_inv, d2))
}

/// Joseph-form 3D ESKF measurement update: returns `(dx, mahalanobis_sq)` and updates `p` in place.
pub fn joseph_update_3d(
    p: &mut Mat15,
    h: &[[f64; N]; 3],
    y: [f64; 3],
    r_diag: [f64; 3],
) -> Option<(Vec15, f64)> {
    let mut ph_t = [[0.0; 3]; N];
    for i in 0..N {
        for m in 0..3 {
            let mut s = 0.0;
            for k in 0..N {
                if h[m][k] != 0.0 {
                    s += p[i][k] * h[m][k];
                }
            }
            ph_t[i][m] = s;
        }
    }
    let (_, s_inv, d2) = innovation_3d(p, h, y, r_diag)?;

    // Kalman gain K = P H^T S^-1 (15x3)
    let mut k_gain = [[0.0; 3]; N];
    for i in 0..N {
        for c in 0..3 {
            k_gain[i][c] = ph_t[i][0] * s_inv[0][c]
                + ph_t[i][1] * s_inv[1][c]
                + ph_t[i][2] * s_inv[2][c];
        }
    }

    // Error state increment dx = K y
    let mut dx = [0.0; N];
    for i in 0..N {
        dx[i] = k_gain[i][0] * y[0] + k_gain[i][1] * y[1] + k_gain[i][2] * y[2];
    }

    // I_KH = I - K H
    let mut i_kh = eye15();
    for i in 0..N {
        for j in 0..N {
            let mut kh = 0.0;
            for m in 0..3 {
                if h[m][j] != 0.0 {
                    kh += k_gain[i][m] * h[m][j];
                }
            }
            i_kh[i][j] -= kh;
        }
    }

    // Joseph covariance update: P <- (I - K H) P (I - K H)^T + K R K^T
    let mut temp = [[0.0; N]; N];
    for i in 0..N {
        for k in 0..N {
            let a = i_kh[i][k];
            if a == 0.0 {
                continue;
            }
            for j in 0..N {
                temp[i][j] += a * p[k][j];
            }
        }
    }
    let mut p_new = [[0.0; N]; N];
    for i in 0..N {
        for j in i..N {
            let mut sum = 0.0;
            for k in 0..N {
                sum += temp[i][k] * i_kh[j][k];
            }
            for m in 0..3 {
                sum += k_gain[i][m] * r_diag[m] * k_gain[j][m];
            }
            p_new[i][j] = sum;
            p_new[j][i] = sum;
        }
    }
    symmetrize15(&mut p_new);
    *p = p_new;
    Some((dx, d2))
}

/// Joseph-form 1D scalar ESKF measurement update: returns `(dx, mahalanobis_sq)` and updates `p` in place.
pub fn joseph_update_1d(
    p: &mut Mat15,
    h: &[f64; N],
    y: f64,
    r_var: f64,
    max_mahalanobis_sq: Option<f64>,
) -> Option<(Vec15, f64)> {
    let mut ph_t = [0.0; N];
    for i in 0..N {
        let mut s = 0.0;
        for k in 0..N {
            if h[k] != 0.0 {
                s += p[i][k] * h[k];
            }
        }
        ph_t[i] = s;
    }
    let mut s_val = r_var;
    for k in 0..N {
        if h[k] != 0.0 {
            s_val += h[k] * ph_t[k];
        }
    }
    if !s_val.is_finite() || s_val <= 1e-18 {
        return None;
    }
    let d2 = (y * y) / s_val;
    if let Some(gate) = max_mahalanobis_sq {
        if d2 > gate {
            return None;
        }
    }
    let inv_s = 1.0 / s_val;
    let mut k_gain = [0.0; N];
    let mut dx = [0.0; N];
    for i in 0..N {
        k_gain[i] = ph_t[i] * inv_s;
        dx[i] = k_gain[i] * y;
    }

    // Joseph form: P <- (I - k h^T) P (I - k h^T)^T + r_var * k k^T
    // Algebraic simplification (exact):
    // Let hp[j] = (h^T P)[j] = ph_t[j] (since P symmetric).
    // (I - k h^T) P (I - h k^T) + r k k^T = P - k ph_t^T - ph_t k^T + (h^T P h + r) k k^T
    // Since h^T P h + r = s_val and k = ph_t / s_val, this preserves exact Joseph symmetry cleanly:
    let mut p_new = [[0.0; N]; N];
    for i in 0..N {
        for j in i..N {
            let v = p[i][j] - k_gain[i] * ph_t[j] - ph_t[i] * k_gain[j]
                + s_val * k_gain[i] * k_gain[j];
            p_new[i][j] = v;
            p_new[j][i] = v;
        }
    }
    symmetrize15(&mut p_new);
    *p = p_new;
    Some((dx, d2))
}
