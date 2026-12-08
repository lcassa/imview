//! Orientação como elemento do grupo diedral D4: espelho horizontal opcional seguido de
//! `rot` quartos de volta no sentido horário. Combina a tag EXIF com as rotações do usuário,
//! sem nunca reordenar pixels na CPU: a GPU aplica tudo na hora de desenhar.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Orient {
    /// Quartos de volta no sentido horário (0..4), aplicados depois do espelho.
    pub rot: u8,
    /// Espelho horizontal, aplicado antes da rotação.
    pub flip: bool,
}

impl Orient {
    pub const IDENTITY: Orient = Orient { rot: 0, flip: false };

    /// A partir da tag EXIF Orientation (1..8).
    pub fn from_exif(v: u32) -> Orient {
        let (rot, flip) = match v {
            2 => (0, true),
            3 => (2, false),
            4 => (2, true),
            5 => (3, true),
            6 => (1, false),
            7 => (1, true),
            8 => (3, false),
            _ => (0, false),
        };
        Orient { rot, flip }
    }

    pub fn to_exif(self) -> u32 {
        match (self.rot, self.flip) {
            (0, false) => 1,
            (0, true) => 2,
            (2, false) => 3,
            (2, true) => 4,
            (3, true) => 5,
            (1, false) => 6,
            (1, true) => 7,
            (3, false) => 8,
            _ => 1,
        }
    }

    pub fn is_identity(self) -> bool {
        self == Orient::IDENTITY
    }

    /// Gira a imagem exibida 90° no sentido horário (ou anti-horário com `cw = false`).
    pub fn rotated(self, cw: bool) -> Orient {
        Orient { rot: (self.rot + if cw { 1 } else { 3 }) % 4, flip: self.flip }
    }

    /// Espelha a imagem exibida na horizontal: F·R(r)·F^f = R(-r)·F^(f+1).
    pub fn flipped_h(self) -> Orient {
        Orient { rot: (4 - self.rot) % 4, flip: !self.flip }
    }

    /// Espelho vertical = R(2)·espelho horizontal.
    pub fn flipped_v(self) -> Orient {
        let h = self.flipped_h();
        Orient { rot: (h.rot + 2) % 4, flip: h.flip }
    }

    /// `self` seguido de `other` (other aplicado sobre o resultado de self).
    pub fn then(self, other: Orient) -> Orient {
        let mut o = self;
        if other.flip {
            o = o.flipped_h();
        }
        for _ in 0..other.rot {
            o = o.rotated(true);
        }
        o
    }

    /// Inversa: a transformação que desfaz esta.
    #[cfg(test)]
    pub fn inverse(self) -> Orient {
        (0..8)
            .map(|i| Orient { rot: i % 4, flip: i >= 4 })
            .find(|c| self.then(*c).is_identity())
            .unwrap_or(Orient::IDENTITY)
    }

    pub fn swaps_axes(self) -> bool {
        self.rot % 2 == 1
    }

    /// Tamanho exibido de uma imagem w×h.
    pub fn display_size(self, w: u32, h: u32) -> (u32, u32) {
        if self.swaps_axes() {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// Leva um ponto da imagem de origem (w×h, coordenadas contínuas) para a imagem exibida.
    pub fn map(self, w: f32, h: f32, x: f32, y: f32) -> (f32, f32) {
        let (mut x, mut y) = (x, y);
        let (mut cw, mut ch) = (w, h);
        if self.flip {
            x = cw - x;
        }
        for _ in 0..self.rot {
            // 90° horário: (x, y) em cw×ch -> (ch - y, x) em ch×cw
            let nx = ch - y;
            let ny = x;
            x = nx;
            y = ny;
            std::mem::swap(&mut cw, &mut ch);
        }
        (x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exif_roundtrip() {
        for v in 1..=8 {
            assert_eq!(Orient::from_exif(v).to_exif(), v);
        }
    }

    #[test]
    fn exif6_is_rotate_cw() {
        // canto superior esquerdo de uma imagem 4x2 vai para o canto superior direito (2x4)
        let o = Orient::from_exif(6);
        assert_eq!(o.map(4.0, 2.0, 0.0, 0.0), (2.0, 0.0));
        assert_eq!(o.display_size(4, 2), (2, 4));
    }

    #[test]
    fn exif5_is_transpose() {
        let o = Orient::from_exif(5);
        assert_eq!(o.map(4.0, 2.0, 3.0, 1.0), (1.0, 3.0));
    }

    #[test]
    fn group_laws() {
        let all: Vec<Orient> = (0..8).map(|i| Orient { rot: i % 4, flip: i >= 4 }).collect();
        for &a in &all {
            assert!(a.then(a.inverse()).is_identity());
            assert_eq!(a.flipped_h().flipped_h(), a);
            assert_eq!(a.flipped_v().flipped_v(), a);
            assert_eq!(a.rotated(true).rotated(false), a);
            // map compõe como then
            for &b in &all {
                let (w, h) = (5.0, 3.0);
                let (x, y) = a.map(w, h, 1.0, 2.0);
                let (dw, dh) = if a.swaps_axes() { (h, w) } else { (w, h) };
                assert_eq!(b.map(dw, dh, x, y), a.then(b).map(w, h, 1.0, 2.0));
            }
        }
    }
}
