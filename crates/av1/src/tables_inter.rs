//! Tablas de la especificacion de AV1 (AV1 Bitstream & Decoding Process Specification,
//! Copyright 2018 The Alliance for Open Media; licencias en aomedia.org/license, de patentes libre
//! de regalias). Generado a partir del texto de la especificacion; cada tabla lleva su nombre.

#![allow(clippy::unreadable_literal)]

use crate::consts::*;

/// `Default_Intrabc_Cdf` de la especificacion.
pub static DEFAULT_INTRABC_CDF: [u16; 3] = [30531, 32768, 0];

/// `Default_Txfm_Split_Cdf` de la especificacion.
pub static DEFAULT_TXFM_SPLIT_CDF: [[u16; 3]; 21] = [
    [28581, 32768, 0],
    [23846, 32768, 0],
    [20847, 32768, 0],
    [24315, 32768, 0],
    [18196, 32768, 0],
    [12133, 32768, 0],
    [18791, 32768, 0],
    [10887, 32768, 0],
    [11005, 32768, 0],
    [27179, 32768, 0],
    [20004, 32768, 0],
    [11281, 32768, 0],
    [26549, 32768, 0],
    [19308, 32768, 0],
    [14224, 32768, 0],
    [28015, 32768, 0],
    [21546, 32768, 0],
    [14400, 32768, 0],
    [28165, 32768, 0],
    [22401, 32768, 0],
    [16088, 32768, 0],
];

/// `Default_Mv_Joint_Cdf` de la especificacion.
pub static DEFAULT_MV_JOINT_CDF: [u16; 5] = [4096, 11264, 19328, 32768, 0];

/// `Default_Mv_Class_Cdf` de la especificacion.
pub static DEFAULT_MV_CLASS_CDF: [[u16; 12]; 2] = [
    [28672, 30976, 31858, 32320, 32551, 32656, 32740, 32757, 32762, 32767, 32768, 0],
    [28672, 30976, 31858, 32320, 32551, 32656, 32740, 32757, 32762, 32767, 32768, 0],
];

/// `Default_Mv_Class0_Bit_Cdf` de la especificacion.
pub static DEFAULT_MV_CLASS0_BIT_CDF: [u16; 3] = [27648, 32768, 0];

/// `Default_Mv_Sign_Cdf` de la especificacion.
pub static DEFAULT_MV_SIGN_CDF: [u16; 3] = [16384, 32768, 0];

/// `Default_Mv_Bit_Cdf` de la especificacion.
pub static DEFAULT_MV_BIT_CDF: [[u16; 3]; 10] = [
    [17408, 32768, 0],
    [17920, 32768, 0],
    [18944, 32768, 0],
    [20480, 32768, 0],
    [22528, 32768, 0],
    [24576, 32768, 0],
    [28672, 32768, 0],
    [29952, 32768, 0],
    [29952, 32768, 0],
    [30720, 32768, 0],
];

/// `Default_Inter_Tx_Type_Set1_Cdf` de la especificacion.
pub static DEFAULT_INTER_TX_TYPE_SET1_CDF: [[u16; 17]; 2] = [
    [4458, 5560, 7695, 9709, 13330, 14789, 17537, 20266, 21504, 22848, 23934, 25474, 27727, 28915, 30631, 32768, 0],
    [1645, 2573, 4778, 5711, 7807, 8622, 10522, 15357, 17674, 20408, 22517, 25010, 27116, 28856, 30749, 32768, 0],
];

/// `Default_Inter_Tx_Type_Set2_Cdf` de la especificacion.
pub static DEFAULT_INTER_TX_TYPE_SET2_CDF: [u16; 13] = [770, 2421, 5225, 12907, 15819, 18927, 21561, 24089, 26595, 28526, 30529, 32768, 0];

/// `Default_Inter_Tx_Type_Set3_Cdf` de la especificacion.
pub static DEFAULT_INTER_TX_TYPE_SET3_CDF: [[u16; 3]; 4] = [[16384, 32768, 0], [4167, 32768, 0], [1998, 32768, 0], [748, 32768, 0]];

/// `Tx_Type_In_Set_Inter` de la especificacion.
pub static TX_TYPE_IN_SET_INTER: [[u8; 16]; 4] = [
    [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0],
    [1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0],
];

/// `Tx_Type_Inter_Inv_Set1` de la especificacion.
pub static TX_TYPE_INTER_INV_SET1: [u8; 16] = [
    IDTX as u8,
    V_DCT as u8,
    H_DCT as u8,
    V_ADST as u8,
    H_ADST as u8,
    V_FLIPADST as u8,
    H_FLIPADST as u8,
    DCT_DCT as u8,
    ADST_DCT as u8,
    DCT_ADST as u8,
    FLIPADST_DCT as u8,
    DCT_FLIPADST as u8,
    ADST_ADST as u8,
    FLIPADST_FLIPADST as u8,
    ADST_FLIPADST as u8,
    FLIPADST_ADST as u8,
];

/// `Tx_Type_Inter_Inv_Set2` de la especificacion.
pub static TX_TYPE_INTER_INV_SET2: [u8; 12] = [
    IDTX as u8,
    V_DCT as u8,
    H_DCT as u8,
    DCT_DCT as u8,
    ADST_DCT as u8,
    DCT_ADST as u8,
    FLIPADST_DCT as u8,
    DCT_FLIPADST as u8,
    ADST_ADST as u8,
    FLIPADST_FLIPADST as u8,
    ADST_FLIPADST as u8,
    FLIPADST_ADST as u8,
];

/// `Tx_Type_Inter_Inv_Set3` de la especificacion.
pub static TX_TYPE_INTER_INV_SET3: [u8; 2] = [IDTX as u8, DCT_DCT as u8];
